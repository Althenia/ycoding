import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { editor, element, idle, named, screen, searchBox, tap, typeText } from "./phone-connected-actions"

const port = 4828
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
  browser = await launchBrowser(chrome, 1440, 900)
}, 240_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const until = async (page: Page, expression: string, label: string, timeout = 60_000) => {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (width: number, mode = "focus") => {
  const page = await browser.openPage()
  const phone = width < 768
  if (phone) await page.setMobileViewport(width, 844)
  if (!phone) await page.setViewport(width, 1000)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-${phone ? 390 : 1440}&sessionView=${mode}&details=folded&theme=dark`)
  await until(page, phone ? `${screen} === 'focus' && !!document.querySelector('.phone-transcript [data-message-id="msg_twice"]') && !!${element(editor)}` : `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] :is(.transcript-message, .swimlanes__card)')`, mode)
  return page
}

const settle = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))).then(() => Promise.allSettled(document.getAnimations().filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))).then(() => true)`)
const openSettings = async (page: Page) => {
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await until(page, `!!document.querySelector('.overlay--sessions-sheet a[data-destination="settings"]')`, "destinations")
  await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="settings"]').click()`)
}
const click = (page: Page, selector: string) => page.evaluate(`document.querySelector('${selector}').click()`)
const centered = async (page: Page) => {
  await settle(page)
  expect(await page.evaluate(`(() => {
    const box = s => document.querySelector(s)?.getBoundingClientRect()
    const companion = document.querySelector('#session-companion-panel:not([inert])[data-mode="docked"][data-expanded="false"][data-collapsed="false"]')
    const dock = companion?.getBoundingClientRect()
    const left = companion?.dataset.edge === 'left' && dock ? dock.right : 0
    const right = companion?.dataset.edge === 'right' && dock ? dock.left : innerWidth
    const trackWidth = right - left
    const lane = box('.conversation-pane'), composer = box('.composer--footer .composer__body')
    const composerHost = box('.composer-resident .composer')
    const laneOk = lane && lane.width <= (innerWidth >= 1600 ? 1080 : 1024) && (trackWidth < 1200 || !document.querySelector('.conversation-pane[data-session-view="focus"]') || lane.width > 900)
    const hostWidth = composerHost && composerHost.width <= trackWidth + 1 ? composerHost.width : trackWidth
    const expectedComposer = Math.min(Math.round(hostWidth * 0.91), 850, innerWidth >= 1024 ? hostWidth - 88 : hostWidth)
    const composerOk = composer && composer.width <= 850.5 && Math.abs(composer.width - expectedComposer) <= 2
    return laneOk && composerOk && [lane, composer].every(b => b && Math.abs(b.left + b.right - left - right) < 22 && b.left >= left && b.right <= right)
  })()`)).toBe(true)
}

test("Reading Room stays centered beneath independent panels and keeps the real receipt below the prompt", async () => {
  const page = await open(1600)
  try {
    expect(await page.evaluate(`document.querySelectorAll('.reader-switch button[aria-expanded="false"]').length`)).toBe(2)
    await centered(page)
    expect(await page.evaluate(`document.querySelector('.composer__input').placeholder === 'Message YCoding…' && !document.querySelector('.transcript-activity__live')`)).toBe(true)
    const visible = `document.querySelector('.transcript-message__bubble')?.getBoundingClientRect().top > document.querySelector('.top-bar').getBoundingClientRect().bottom`
    const jump = '.transcript-navigation__controls [aria-label="Jump to top"]'
    await until(page, `${visible} || !!document.querySelector('${jump}')`, "visible prompt or Jump to top control")
    if (!await page.evaluate(visible)) await click(page, jump)
    await until(page, visible, "visible user bubble")
    expect(await page.evaluate(`(() => {
      const row = document.querySelector('.transcript-message--user'), bubble = row.querySelector('.transcript-message__bubble'), receipt = row.querySelector('.transcript-message__receipt')
      return row.ariaLabel === 'You' && !bubble.querySelector('.transcript-message__prompt') && !!receipt.querySelector('svg') && receipt.getBoundingClientRect().top >= bubble.getBoundingClientRect().bottom && Math.abs(receipt.getBoundingClientRect().right - bubble.getBoundingClientRect().right) < 16 && bubble.getBoundingClientRect().left > row.parentElement.getBoundingClientRect().left + 40
    })()`)).toBe(true)
    await click(page, '[aria-controls="reader-sessions"]')
    await until(page, `!!document.querySelector('#reader-sessions .session-row')`, "Session results")
    await centered(page)
    await click(page, '[aria-controls="reader-changes"]')
    await until(page, `!!document.querySelector('#reader-changes .file-change-card__line')`, "Recorded diff")
    await centered(page)
    expect(await page.evaluate(`document.querySelector('#reader-changes').innerText.includes('exit 0')`)).toBe(true)
    await click(page, '[aria-label="Close Sessions"]')
    await centered(page)
    await click(page, '[aria-label="Close Changes"]')
    await centered(page)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-controls')`)).toBe("reader-changes")
  } finally { await page.close() }
}, 240_000)

const checkHeader = async (page: Page, selector = ".top-bar") => {
  await settle(page)
  expect(await page.evaluate(`(() => {
    const bar = document.querySelector('${selector}')
    const boxes = [...bar.querySelectorAll('button, .top-bar__brand, .remote-connection')].map(node => node.getBoundingClientRect()).filter(b => b.width > 0)
    return boxes.length >= 2 && bar.scrollWidth <= bar.clientWidth && boxes.every((a, i) => a.left >= 0 && a.right <= innerWidth && boxes.slice(i + 1).every(b =>
      a.bottom <= b.top + .5 || a.top >= b.bottom - .5 || a.left >= b.right - .5 || a.right <= b.left + .5))
  })()`)).toBe(true)
}

for (const width of [768, 1100, 1200, 1600]) {
  test(`Reading Room keeps separated actions above a stationary canvas at ${width}px`, async () => {
    const page = await open(width)
    try {
      await checkHeader(page)
      await click(page, '[aria-controls="reader-sessions"]')
      await click(page, '[aria-controls="reader-changes"]')
      await centered(page)
      expect(await page.evaluate(`document.querySelector('#reader-sessions').getBoundingClientRect().left === 0 && document.querySelector('.top-bar__repository').scrollWidth <= document.querySelector('.top-bar__repository').clientWidth + 1`)).toBe(true)
      await page.pressEscape()
      await until(page, `!document.querySelector('#reader-changes') && !!document.querySelector('#reader-sessions')`, "independent Escape")
    } finally { await page.close() }
  }, 240_000)
}

test("Timeline selection updates Inspector evidence, opens the exact Focus turn and returns to that event", async () => {
  const page = await open(1600, "timeline")
  try {
    await checkHeader(page)
    await centered(page)
    expect(await page.evaluate(`document.querySelector('[aria-controls="reader-changes"]').textContent.trim()`)).toBe("Inspector")
    await click(page, '[aria-controls="reader-changes"]')
    await click(page, '.swimlanes__card[data-kind="artifact"]')
    await until(page, `document.querySelector('#reader-changes')?.innerText.includes('exit 0') && !!document.querySelector('#reader-changes .file-change-card__line--added')`, "selected diff and checks")
    await centered(page)
    const cardClear1600 = await page.evaluate(`(() => {
      const inspector = document.querySelector('#reader-changes').getBoundingClientRect()
      const card = document.querySelector('.swimlanes__card[data-kind="artifact"]')
      const cardRect = card.getBoundingClientRect()
      const cardHit = document.elementFromPoint(cardRect.left + cardRect.width / 2, cardRect.top + cardRect.height / 2)
      return {
        inspectorLeft: Math.round(inspector.left),
        cardRight: Math.round(cardRect.right),
        cardClear: cardRect.right <= inspector.left + 0.5,
        cardHit: !!cardHit && card.contains(cardHit),
      }
    })()`)
    expect(cardClear1600).toMatchObject({ cardClear: true, cardHit: true })
    await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 0`)
    await settle(page)
    const headClear1600 = await page.evaluate(`(() => {
      const inspector = document.querySelector('#reader-changes').getBoundingClientRect()
      const head = document.querySelector('.timeline-view__head h2').getBoundingClientRect()
      const follow = document.querySelector('.timeline-view__head button')
      const followRect = follow.getBoundingClientRect()
      const followHit = document.elementFromPoint(followRect.left + followRect.width / 2, followRect.top + followRect.height / 2)
      return {
        inspectorLeft: Math.round(inspector.left),
        headRight: Math.round(head.right),
        followRight: Math.round(followRect.right),
        followClear: followRect.right <= inspector.left + 0.5,
        followHit: !!followHit && follow.contains(followHit),
      }
    })()`)
    expect(headClear1600).toMatchObject({ followClear: true, followHit: true })
    await click(page, '[data-sheet-id="event:prompt:msg_twice"]')
    await until(page, `!document.querySelector('#reader-changes .file-change-card') && !document.querySelector('#reader-changes .reader-evidence__events')`, "no evidence from another unit")
    await click(page, '.swimlanes__card[data-kind="artifact"]')
    await click(page, '.reader-evidence > button')
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] [data-message-id="msg_sorted"]') && !document.querySelector('#reader-changes')`, "Focus anchor")
    await page.pressEscape()
    await until(page, `document.activeElement?.dataset.sheetId === 'event:artifact:msg_sorted:0'`, "original Timeline event")
  } finally { await page.close() }
}, 240_000)

test("1000×600: Timeline right Inspector narrows to 320px, clears headings/controls/cards, and Escape restores focus on evidence close", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1000, 600)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=timeline&details=folded&theme=dark`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__card')`, "timeline cards")
    await click(page, '[aria-controls="reader-changes"]')
    await until(page, `!!document.querySelector('#reader-changes .reader-evidence')`, "timeline inspector")
    await settle(page)
    await page.evaluate(`document.querySelectorAll('.fixture__banner,.fixture__controls').forEach(element => element.remove()); document.querySelector('.fixture').style.height = '100dvh'`)
    await settle(page)
    await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 0`)
    await settle(page)
    const geometry = await page.evaluate(`(() => {
      const inspector = document.querySelector('#reader-changes').getBoundingClientRect()
      const heading = document.querySelector('.timeline-view__head h2').getBoundingClientRect()
      const follow = document.querySelector('.timeline-view__head button')
      const followRect = follow.getBoundingClientRect()
      const followHit = document.elementFromPoint(followRect.left + followRect.width / 2, followRect.top + followRect.height / 2)
      const historyBtn = document.querySelector('.timeline-history__actions button')
      const historyRect = historyBtn?.getBoundingClientRect()
      const historyHit = historyRect ? document.elementFromPoint(historyRect.left + historyRect.width / 2, historyRect.top + historyRect.height / 2) : null
      const scroll = document.querySelector('.workspace__scroll').getBoundingClientRect()
      const composerTop = document.querySelector('.composer-resident:not([inert]) .composer__body').getBoundingClientRect().top
      const cards = [...document.querySelectorAll('.swimlanes__card')].map(card => {
        const r = card.getBoundingClientRect()
        const visible = r.top >= scroll.top && r.bottom <= composerTop
        const hit = visible ? document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) : null
        return {
          title: card.textContent?.trim().slice(0, 40),
          right: Math.round(r.right),
          visible,
          clear: r.right <= inspector.left + 0.5,
          hitTestable: !visible || (!!hit && card.contains(hit)),
        }
      })
      return {
        inspectorWidth: Math.round(inspector.width),
        inspectorLeft: Math.round(inspector.left),
        headingRight: Math.round(heading.right),
        headingClear: heading.right <= inspector.left + 0.5,
        followRight: Math.round(followRect.right),
        followClear: followRect.right <= inspector.left + 0.5,
        followHit: !!followHit && follow.contains(followHit),
        historyRight: historyRect ? Math.round(historyRect.right) : null,
        historyClear: !historyRect || historyRect.right <= inspector.left + 0.5,
        historyHit: !historyRect || (!!historyHit && historyBtn.contains(historyHit)),
        allCardsClear: cards.every(c => c.clear),
        visibleCardsHit: cards.filter(c => c.visible).length > 0 && cards.every(c => c.hitTestable),
        scrollY: window.scrollY,
        overflowX: document.documentElement.scrollWidth > innerWidth,
        cards: cards.slice(0, 4),
      }
    })()`, decodeRecord)
    const dir = process.env.YCODING_WEB_CAPTURE_DIR
    if (dir) {
      await Bun.write(`${dir}/timeline-inspector-1000-dark.json`, JSON.stringify(geometry, null, 2))
      await Bun.write(`${dir}/timeline-inspector-1000-dark.png`, Buffer.from(await page.screenshot(), "base64"))
    }
    expect(geometry.inspectorWidth).toBe(320)
    expect(geometry.headingClear).toBe(true)
    expect(geometry.followClear).toBe(true)
    expect(geometry.followHit).toBe(true)
    expect(geometry.historyClear).toBe(true)
    expect(geometry.historyHit).toBe(true)
    expect(geometry.allCardsClear).toBe(true)
    expect(geometry.visibleCardsHit).toBe(true)
    expect(geometry.scrollY).toBe(0)
    expect(geometry.overflowX).toBe(false)

    await click(page, '.swimlanes__card[data-kind="artifact"]')
    await until(page, `[...document.querySelectorAll('.reader-evidence > button')].some(b => b.textContent?.includes('Inspect evidence'))`, "Inspect evidence action")
    await page.evaluate(`[...document.querySelectorAll('.reader-evidence > button')].find(b => b.textContent?.includes('Inspect evidence')).click()`)
    await until(page, `!!document.querySelector('.evidence-desk') && !document.querySelector('#reader-changes')`, "evidence desk opened from timeline inspector")
    await page.evaluate(`document.activeElement?.blur?.()`)
    expect(await page.evaluate(`document.activeElement === document.body`)).toBe(true)
    await page.pressEscape()
    await until(page, `!document.querySelector('.evidence-desk')`, "evidence desk dismissed by global Escape")
    await settle(page)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.atelier-tabs [aria-selected="true"]')`)).toBe(true)
  } finally { await page.close() }
}, 240_000)

const phoneSheets = {
  sessions: { trigger: '.phone__header [aria-label="More"]', name: 'Session actions', action: 'Share' },
  changes: { trigger: '.phone__header [aria-label="Run details"]', name: 'Run details', action: 'Captured changes' },
} as const
const sheet = (side: keyof typeof phoneSheets) => `dialog.phone-sheet[open][aria-label="${phoneSheets[side].name}"]`
const phoneAction = (side: keyof typeof phoneSheets) => `${sheet(side)} [aria-label="${phoneSheets[side].action}"]`
const openSheet = async (page: Page, side: keyof typeof phoneSheets) => {
  await tap(page, element(phoneSheets[side].trigger))
  await until(page, `${element(phoneAction(side))}?.disabled === false`, phoneSheets[side].name)
  await idle(page)
  expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length === 1 && ${element(sheet(side))}.contains(document.activeElement)`)).toBe(true)
}
const dismissSheet = async (page: Page, trigger: string) => {
  await page.pressEscape()
  await until(page, `!document.querySelector('dialog[open]') && document.activeElement === ${element(trigger)}`, `focus return to ${trigger}`)
}
const chatSearch = 'input[aria-label="Find a session"]'
const searchChats = async (page: Page) => {
  await until(page, `${screen} === 'sessions' && Boolean(${named("Find a session")})`, "Chats")
  await idle(page)
  await tap(page, named("Find a session"))
  await until(page, `!!${element(chatSearch)}`, "Session search")
}
const scroller = (phone: boolean) => phone ? ".phone__scroll" : ".workspace__scroll"
const card = (phone: boolean) => phone ? ".phone-compose__row" : ".composer--footer .composer__body"
const draft = (phone: boolean) => phone ? editor : ".composer-resident textarea"
const pauseReading = async (page: Page, width: number) => {
  const phone = width < 768
  const root = element(scroller(phone))
  await page.wheel(width / 2, 300, 0, -300)
  await until(page, `${root}.scrollTop + 100 < ${root}.scrollHeight - ${root}.clientHeight`, "paused reader")
  await page.evaluate(`${root}.scrollTop = 440`)
  const row = element('[data-message-id="probe_prompt_2"]')
  await until(page, `!!${row}`, "reading anchor")
  if (!phone) return
  await until(page, `!!document.querySelector('.phone-latest button')`, "return to latest control")
  await settle(page)
  await page.evaluate(`${row}.scrollIntoView({block:'center', behavior:'instant'})`)
  await settle(page)
}

for (const width of [320, 390]) {
  test(`Reading Room phone ${width}px has single Session and Run triggers, inset sheets and focus return`, async () => {
    const page = await open(width)
    try {
      await checkHeader(page, ".phone__header")
      expect(await page.evaluate(`!!document.querySelector('.phone-compose') && !document.querySelector('.reader-switch, .phone__tabs, .workspace__scroll')`)).toBe(true)
      for (const side of ["sessions", "changes"] as const) {
        const trigger = phoneSheets[side].trigger
        expect(await page.evaluate(`Array.from(document.querySelectorAll('${trigger}'), b => b.offsetHeight >= 44 && b.offsetWidth >= 44 && b.getAttribute('aria-haspopup') === 'dialog')`)).toEqual([true])
        await openSheet(page, side)
        expect(await page.evaluate(`(() => {
          const panel = ${element(sheet(side))}, field = ${element(phoneAction(side))}.getBoundingClientRect()
          return field.left === 12 && field.right === innerWidth - 12 && field.height === 58 && panel.scrollWidth <= panel.clientWidth && document.documentElement.scrollWidth <= innerWidth
        })()`)).toBe(true)
        await dismissSheet(page, trigger)
      }
      await openSheet(page, "changes")
      await tap(page, element(phoneAction("changes")))
      const change = '[data-message-id="msg_sorted"][data-file="src/page.ts"] button'
      await until(page, `${screen} === 'changes' && !!${element(change)}`, "recorded change in the selected chat")
      await idle(page)
      await tap(page, element(change))
      await until(page, `${screen} === 'diff' && document.querySelector('.pd-diff [data-kind="added"]')?.textContent.includes('byId.get(id)')`, "exact changed line")
      await page.pressEscape()
      await until(page, `${screen} === 'changes' && document.activeElement === ${element(change)}`, "return to selected change")
      await page.pressEscape()
      await until(page, `${screen} === 'focus' && document.activeElement === ${element(phoneSheets.changes.trigger)}`, "return to reader")
      await tap(page, named("Back", ".phone__header"))
      await searchChats(page)
      expect(await page.evaluate(`(() => {
        const field = document.querySelector('.pd-search').getBoundingClientRect()
        return field.left === 20 && field.right === innerWidth - 20 && document.documentElement.scrollWidth <= innerWidth
      })()`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [1440, 390]) for (const mode of ["focus", "timeline"]) for (const choice of ["open", "closed"]) {
  const sides = mode === "focus" ? ["sessions", "changes"] as const : ["sessions"] as const
  for (const side of sides) test(`${mode} keeps explicit ${side} ${choice} intent and keyboard focus across live updates at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      const phone = width < 768
      if (phone) await page.setMobileViewport(width, 844)
      if (!phone) await page.setViewport(width, 900)
      await page.setReducedMotion(phone)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=${mode}&theme=${phone ? "light" : "dark"}`)
      const chats = phone && mode === "timeline"
      await until(page, phone ? `${screen} === 'focus' && !!document.querySelector('.phone-transcript [data-message-id="probe_tail"]')` : `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] :is(.transcript-message, .swimlanes__card)')`, mode)
      const toggle = `[aria-controls="reader-${side}"]`
      const opener = chats ? '.phone-section button' : phone ? phoneSheets[side].trigger : toggle
      const search = chats ? chatSearch : phone ? phoneAction(side) : side === "sessions" ? '#reader-sessions input[type="search"]' : '#reader-changes [role="tab"][aria-selected="true"]'
      const panel = chats ? '.pd-search' : phone ? `${sheet(side)} .overlay__surface` : `#reader-${side}`
      const reader = chats ? 'ul[aria-label="Chats"]' : phone ? '.phone-transcript' : '.conversation-pane'
      const footer = chats ? '.phone__tabs' : phone ? card(true) : '.composer__body'
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      if (mode === "focus") await until(page, `!!document.querySelector('[data-message-id="probe_tail"] .transcript-md__code')`, "live assistant")
      await settle(page)
      if (side === "changes") {
        if (phone) await pauseReading(page, width)
        if (!phone) await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); root.scrollTop=440 })()`)
        await page.evaluate(`new Promise(resolve => {
          const root = ${element(scroller(phone))}
          let last, since = performance.now()
          const tick = now => {
            const state = [root.scrollTop,root.scrollHeight,root.querySelector('[data-message-id]')?.getBoundingClientRect().top].join(':')
            if (state !== last) { last=state; since=now }
            if (now - since >= 250) resolve(true)
            else requestAnimationFrame(tick)
          }
          requestAnimationFrame(tick)
        })`)
        await settle(page)
      }
      if (chats) {
        await openSheet(page, "changes")
        await tap(page, named("Timeline", sheet("changes")))
        await until(page, `${screen} === 'timeline' && !!document.querySelector('.phone-events [data-message-id="probe_prompt_2"] button')`, "Timeline prompt")
        await idle(page)
        await tap(page, named("Chats", ".phone__tabs"))
        await searchChats(page)
      }
      if (phone && !chats) await openSheet(page, side)
      if (!phone) await click(page, toggle)
      await until(page, `!!document.querySelector('${search}')`, "panel control")
      await settle(page)
      await page.evaluate(`document.querySelector('${search}').focus()`)
      if (choice === "closed") {
        if (chats) await tap(page, named("Close filters"))
        if (!chats) await page.pressEscape()
        await until(page, `!${element(panel)} && document.activeElement === ${element(opener)}`, "focus return")
      }
      await page.evaluate(`window.intentFocus = document.activeElement; window.intentRoot = ${element(reader)}`)
      const sample = async (stage: string) => {
        await settle(page)
        const output = process.env.YCODING_WEB_CAPTURE_DIR
        const result = await page.evaluate(`(() => {
          const panel = ${element(panel)}
          const box = selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.width] }
          const scroll = ${element(scroller(phone))}
          const row = scroll.querySelector('[data-message-id="probe_prompt_2"]')
          const anchor = '${mode}' === 'focus' && '${side}' === 'changes' ? [row?.dataset.messageId, Math.round(row?.getBoundingClientRect().top - scroll.getBoundingClientRect().top)] : undefined
          return { width: panel?.getBoundingClientRect().width ?? 0, sameRoot: window.intentRoot === ${element(reader)}, focused: document.activeElement === window.intentFocus && document.activeElement !== document.body, path: location.pathname + location.hash, viewport: innerWidth, transcript: box('${reader}'), composer: box('${footer}'), anchor }
        })()`)
        if (output) {
          const stem = `${output}/${mode}-${width}-${choice}-${side}-${stage}`
          await Bun.write(`${stem}.png`, Buffer.from(await page.screenshot(), "base64"))
          const scrollTop = await page.evaluate(`${element(scroller(phone))}.scrollTop`)
          await Bun.write(`${stem}.json`, JSON.stringify({ result, scrollTop }))
        }
        return result
      }
      const before = await sample("initial")
      expect(before).toMatchObject({ sameRoot: true, focused: true, viewport: width })
      expect(await page.evaluate(`Boolean(${element(panel)}?.offsetWidth)`)).toBe(choice === "open")
      expect(await page.evaluate(`document.activeElement === document.querySelector('${choice === "open" ? search : opener}')`)).toBe(true)
      await page.evaluate(`for (let i = 0; i < 32; i++) window.transcriptDelta('token' + i + ' ')`)
      if (mode === "focus" && side === "sessions") await until(page, `document.querySelector('[data-message-id="probe_tail"]')?.textContent.includes('token31')`, "streamed text")
      expect(await sample("tokens")).toEqual(before)
      await page.evaluate(`window.remoteReadingTail('progress')`)
      expect(await sample("progress")).toEqual(before)
      await page.evaluate(`window.remoteReadingTail('settle')`)
      expect(await sample("terminal")).toEqual(before)
      await page.evaluate(`window.headCount = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
      expect(await sample("away")).toEqual(before)
      await until(page, `remoteOperationReport().operations['session.snapshot'] > window.headCount`, "reconnect head")
      expect(await sample("reconnected")).toEqual(before)
      if (mode === "focus" && side === "changes") {
        await page.evaluate(`window.remoteReadingTail('idle')`)
        await until(page, phone ? `window.responseStatus() === 'idle'` : `!document.querySelector('.composer-glow')`, "execution settled")
        expect(await sample("idle")).toEqual(before)
      }
      if (chats) {
        const event = '.phone-events [data-message-id="probe_prompt_2"] button'
        await page.evaluate(`history.back()`)
        await until(page, `${screen} === 'timeline' && !!${element(event)}`, "restore Timeline")
        await idle(page)
        await tap(page, element(event))
        await until(page, `${screen} === 'focus' && document.activeElement === document.querySelector('[data-message-id="probe_prompt_2"] [data-message-menu]')`, "exact Timeline turn")
        await tap(page, named("Back", ".phone__header"))
        await until(page, `${screen} === 'timeline' && document.activeElement === ${element(event)} && document.activeElement.hasAttribute('aria-current')`, "return to original Timeline event")
        expect(await page.evaluate(`remoteMutationReport().filter(entry => entry.operation === 'session.interrupt')`)).toEqual([])
      }
    } finally { await page.close() }
  }, 240_000)
}

test("Sessions keeps separate wide and phone layouts across layout transitions and views", async () => {
  const page = await open(1200)
  try {
    const toggle = '[aria-controls="reader-sessions"]'
    const panel = `document.querySelector('#reader-sessions')`
    await click(page, toggle)
    await settle(page)
    await page.evaluate(`window.searchField = document.querySelector('#reader-sessions input[type="search"]')`)
    for (const width of [1199, 768]) {
      await page.setViewport(width, 900)
      await checkHeader(page)
      expect(await page.evaluate(`${panel}?.offsetWidth > 0 && window.searchField === document.activeElement`)).toBe(true)
    }
    await page.setViewport(767, 900)
    await until(page, `${screen} === 'focus' && !!${element(editor)} && !${panel} && !document.querySelector('dialog[open]')`, "closed phone layout")
    await page.setCoarsePointer(true)
    await openSheet(page, "sessions")
    await page.setCoarsePointer(false)
    await page.setViewport(768, 900)
    await until(page, `!document.querySelector('.phone') && !!${panel} && !document.querySelector('dialog[open]')`, "restored desktop layout")
    await click(page, toggle)
    expect(await page.evaluate(`!${panel} && document.activeElement === document.querySelector('${toggle}')`)).toBe(true)
    await click(page, toggle)
    await click(page, "#atelier-tab-board")
    await until(page, `!${panel} && !!document.querySelector('.conversation-pane[data-session-view="board"]')`, "Board")
    await click(page, "#atelier-tab-focus")
    await until(page, `!!document.querySelector('${toggle}') && !!${panel}`, "Focus restores its open Sessions panel")
  } finally { await page.close() }
}, 240_000)

for (const control of [".session-filters__option", ".session-row"]) {
  test(`Sessions retains focus on ${control} without allowing offline actions`, async () => {
    const page = await open(1440)
    try {
      await click(page, '[aria-controls="reader-sessions"]')
      await until(page, `!!document.querySelector('#reader-sessions ${control}')`, "panel control")
      await settle(page)
      await page.evaluate(`window.targetControl = document.querySelectorAll('#reader-sessions ${control}')[1]; targetControl.focus(); window.headCount = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
      expect(await page.evaluate(`document.activeElement === targetControl && targetControl.matches(':disabled, [aria-disabled="true"]')`)).toBe(true)
      expect(await page.evaluate(`(() => { const path = location.href; targetControl.click(); return location.href === path && targetControl.ariaPressed !== 'true' })()`)).toBe(true)
      await until(page, `remoteOperationReport().operations['session.snapshot'] > window.headCount`, "reconnect")
      await settle(page)
      expect(await page.evaluate(`document.activeElement === targetControl && !targetControl.matches(':disabled, [aria-disabled="true"]')`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [1440, 1000, 390]) {
  test(`both overlays keep the Focus canvas stationary and restore intent at ${width}`, async () => {
    const page = await open(width)
    try {
      const phone = width < 768
      const observe = async (stage: string) => {
        await settle(page)
        const result = await page.evaluate(`(() => {
          const box = s => { const b = document.querySelector(s).getBoundingClientRect(); return [b.x,b.width].map(Math.round) }
          const reader = ${element(scroller(phone))}
          return { transcript: box('${phone ? ".phone-transcript" : ".conversation-pane"}'), composer: box('${card(phone)}'), scroll: Math.round(reader.scrollTop) }
        })()`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) {
          await Bun.write(`${dir}/canvas-${width}-${stage}.png`, Buffer.from(await page.screenshot(), "base64"))
          await Bun.write(`${dir}/canvas-${width}-${stage}.json`, JSON.stringify(result))
        }
        return result
      }
      const initial = await observe("initial")
      const samples = []
      for (const side of ["sessions", "changes"] as const) {
        if (phone) await openSheet(page, side)
        if (!phone) {
          await click(page, `[aria-controls="reader-${side}"]`)
          await until(page, `!!document.querySelector('#reader-${side}')`, side)
        }
        samples.push(await observe(side))
        if (phone) {
          const bounds = await page.evaluate(`(() => {
            const node = ${element(sheet(side) + " .overlay__surface")}, panel = node.getBoundingClientRect(), view = visualViewport
            const body = node.querySelector('.overlay__body'), head = node.querySelector('.phone-sheet__head')
            const handle = getComputedStyle(head, '::before')
            return { width: Math.round(panel.width), left: Math.round(panel.left), bottom: Math.round(view.height - panel.bottom),
              fits: panel.top >= 12 && Math.abs(panel.height - Math.min(view.height - 12, 70 + body.scrollHeight)) <= 1,
              header: head.offsetHeight, handle: [handle.width, handle.height], radius: getComputedStyle(node).borderTopLeftRadius }
          })()`)
          expect(bounds).toEqual({ width, left: 0, bottom: 0, fits: true, header: 70, handle: ["38px", "4px"], radius: "27px" })
        }
        if (side === "changes" && !phone) {
          const bounds = await page.evaluate(`(() => {
            const node = document.querySelector('.reader-sheet .overlay__surface, #reader-changes.reader-panel')
            const panel = node.getBoundingClientRect(), main = document.querySelector('.workspace__main').getBoundingClientRect()
            const footer = document.querySelector('.composer__controls')?.getBoundingClientRect()
            return { width:panel.width, right:main.right-panel.right, top:panel.top-main.top, bottom:(footer?.top ?? main.bottom)-panel.bottom, rounded:parseFloat(getComputedStyle(node).borderRadius)>0 }
          })()`)
          expect(bounds).toEqual({ width:width < 1200 ? 320 : 440, right:8, top:8, bottom:8, rounded:true })
        }
        if (phone) await dismissSheet(page, phoneSheets[side].trigger)
        if (!phone) {
          await page.pressEscape()
          await until(page, `!document.querySelector('#reader-${side}')`, "panel dismissed")
        }
        samples.push(await observe(`${side}-closed`))
      }
      for (const sample of samples) expect(sample).toEqual(initial)
      if (phone) return
      await click(page, '[aria-controls="reader-sessions"]')
      await click(page, '[aria-controls="reader-changes"]')
      expect(await observe("both")).toEqual(initial)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark&workbench=keep`)
      await until(page, `location.search.includes('workbench=keep') && !!document.querySelector('.conversation-pane')`, "reloaded remote fixture")
      expect(await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).length`)).toBe(1)
      await until(page, `!!document.querySelector('#reader-sessions') && !!document.querySelector('#reader-changes')`, "restored panels")
      expect(await observe("restored")).toEqual(initial)
      await click(page, '[aria-label="Close Sessions"]')
      await click(page, '[aria-label="Close Changes"]')
    } finally { await page.close() }
  }, 240_000)
}

test("mixed Defer queues show live gates across views and keep recovery actionable", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&review=1&deferred=1&sessionView=board`)
    await until(page, `document.querySelector('.top-bar__review')?.textContent.trim() === 'review 5' && !!document.querySelector('.board-sheet[data-kind="gate"] .request')`, "mixed queue")
    for (const mode of ["board", "timeline", "focus"]) {
      await click(page, `#atelier-tab-${mode}`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] .request:not([data-review-item])')`, `live ${mode} request`)
      await settle(page)
      expect(await page.evaluate(`document.querySelectorAll('.conversation-pane [data-review-item]').length`)).toBe(0)
    }
    await click(page, ".top-bar__review")
    await until(page, `!!document.querySelector('.review-box [data-review-row="rvw_child"]')`, "child review")
    await click(page, '.review-box [data-review-row="rvw_child"]')
    await click(page, '.review-box [data-review-item="rvw_child"] .request__fields button')
    await until(page, `location.search.includes('ses_child') && providerAuthState().view?.id === 'ses_child' && providerAuthState().view?.autonomy?.effective?.deferred && !!document.querySelector('.top-bar__review')`, "child Session reviews")
    await settle(page)
    expect(await page.evaluate(`document.querySelectorAll('#pending-requests [data-review-item], .decision-dock__collapsed').length`)).toBe(0)
    expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide')`)).toEqual([])
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&review=recovery&deferred=1&sessionView=focus`)
    await until(page, `!!document.querySelector('#pending-requests [data-review-item="rvw_recovery"]')`, "recovery dock")
    expect(await page.evaluate(`[...document.querySelectorAll('#pending-requests .request__actions button')].map(b=>b.textContent.trim())`)).toEqual(["Continue", "Stop"])
    expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide')`)).toEqual([])
  } finally { await page.close() }
}, 240_000)

for (const width of [390, 1440]) {
  test(`Defer preserves the reader and draft across refresh, reconnect and explicit Review at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      const phone = width === 390
      const review = phone ? 'button[aria-label="Review pending decisions"]' : '.top-bar__review'
      const pending = `${element(review)}?.textContent.trim() === '${phone ? "Review" : "review"} 5'`
      const dock = phone ? '#pending-requests, .decision-dock__collapsed' : '#pending-requests [data-review-item], .decision-dock__collapsed'
      await page.setViewport(width, 900)
      if (phone) await page.setCoarsePointer(true)
      await page.setReducedMotion(phone)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&review=1&deferred=1&sessionView=focus&theme=${width === 390 ? "light" : "dark"}`)
      await until(page, `${pending} && !!document.querySelector('[data-message-id="probe_tail"]')`, "five pending reviews")
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await settle(page)
      const capture = async (stage: string) => {
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/defer-${width}-${stage}.png`, Buffer.from(await page.screenshot(), "base64"))
      }
      await capture("open")
      expect(await page.evaluate(`document.querySelectorAll('${dock}').length`)).toBe(0)
      const deletion = "shell · Deletes a project directory"
      const deferred = (selector: string) => `Array.from(document.querySelectorAll('${selector} .phone-row__value')).filter(item => item.textContent === 'Deferred').length`
      if (phone) {
        await openSheet(page, "changes")
        await until(page, `${deferred(sheet("changes"))} === 5`, "five deferred requests in Run details")
        expect(await page.evaluate(deferred(sheet("changes")))).toBe(5)
        expect(await page.evaluate(`Boolean(${named(deletion, sheet("changes"))})`)).toBe(true)
        await dismissSheet(page, phoneSheets.changes.trigger)
      }
      await pauseReading(page, width)
      await page.evaluate(`window.draft = ${element(draft(phone))}; draft.focus({preventScroll:true}); draft.value = 'Independent draft'; draft.dispatchEvent(new InputEvent('input', {bubbles:true})); draft.setSelectionRange(1, 4, 'forward')`)
      const sample = async (stage: string) => {
        await settle(page)
        const result = await page.evaluate(`(() => {
          const box = selector => document.querySelector(selector).getBoundingClientRect()
          const c = box('${card(phone)}'), r = box('[data-message-id="probe_prompt_2"]'), s = box('${scroller(phone)}')
          return {composer:[c.x,c.y,c.width,c.height].map(Math.round), anchor:Math.round(r.top-s.top), draft:draft.value, focused:document.activeElement===draft,
            visible:r.top>=s.top && r.bottom<=c.top, overflow:document.documentElement.scrollWidth>innerWidth+1,
            selection:[draft.selectionStart,draft.selectionEnd], docks:document.querySelectorAll('${dock}').length}
        })()`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/defer-${width}-${stage}.json`, JSON.stringify(result))
        return result
      }
      const before = await sample("before")
      expect(before).toMatchObject({ focused: true, visible: true, draft: "Independent draft", selection: [1, 4], overflow: false, docks: 0 })
      await page.evaluate(`transcriptDelta('x'.repeat(256)); remoteReadingTail('progress')`)
      expect(await sample("stream")).toEqual(before)
      await page.evaluate(`window.headCount = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
      await until(page, `remoteOperationReport().operations['session.snapshot'] > window.headCount && providerAuthState().live?.status === 'live' && ${pending}`, "reconnected reviews")
      expect(await sample("reconnect")).toEqual(before)
      await page.evaluate(`remoteSetDefer(false)`)
      await until(page, phone ? `Boolean(${named(deletion, "#pending-requests")})` : `!!document.querySelector('#pending-requests [data-review-item]')`, "ordinary dock when off")
      await page.pressEscape()
      await until(page, `!!document.querySelector('.decision-dock__collapsed')`, "collapsed dock")
      const interrupts = () => page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.interrupt').length`)
      expect(await interrupts()).toBe(0)
      await page.pressEscape()
      await until(page, `remoteMutationReport().some(entry=>entry.operation==='session.interrupt')`, "second Escape interrupt")
      await settle(page)
      expect(await interrupts()).toBe(1)
      await page.evaluate(`remoteSetDefer(true)`)
      await until(page, `!document.querySelector('${dock}') && ${pending}`, "stale dock removed")
      expect(await sample("toggle")).toEqual(before)
      const count = phone ? deferred(".phone__page") : `document.querySelectorAll('.review-box [data-review-row]').length`
      if (phone) await tap(page, element(review))
      if (!phone) await click(page, review)
      await until(page, `${count} === 5`, "manual review list")
      if (phone) {
        expect(await page.evaluate(screen)).toBe("reviews")
        await tap(page, named(deletion, ".phone__page"))
        await until(page, `${screen} === 'guard' && ${named("Keep blocked")}?.disabled === false`, "selected guardrail")
        expect(await page.evaluate(`document.querySelector('.pd-fact').innerText`)).toContain("Deletes a project directory")
      }
      if (!phone) await click(page, '.review-box [data-review-row="rvw_delete"]')
      await settle(page)
      await capture("manual")
      expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide')`)).toEqual([])
      if (phone) {
        await tap(page, named("Keep blocked"))
        await until(page, `!${named("Keep blocked")} && remoteMutationReport().some(entry => entry.operation === 'session.review.decide')`, "guardrail decision recorded")
        await tap(page, named("Back", ".phone__header"))
        await until(page, `${screen} === 'reviews' && !${named(deletion)}`, "removed only the resolved guardrail")
      }
      if (!phone) await page.evaluate(`[...document.querySelectorAll('.review-box [data-review-item="rvw_delete"] button')].find(b=>b.textContent.trim()==='Deny').click()`)
      await until(page, `${count} === 4`, "one explicit decision")
      expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide').map(entry=>entry.input)`)).toEqual([{ itemID: "rvw_delete", decision: { kind: "guardrail", reply: "reject" } }])
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [390, 768, 1440]) {
  test(`Daedalus continuity: keep the reader, draft and actions in place at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      const phone = width === 390
      const send = phone ? '.phone-compose__row [aria-label="Send"]' : '.composer__actions .mini-composer__send'
      await page.setViewport(width, 900)
      await page.setReducedMotion(phone)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=focus&theme=${width === 1440 ? "dark" : "light"}`)
      await until(page, `!!document.querySelector('[data-message-id="probe_tail"] .transcript-md__code')`, "streaming reply", 45_000)
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await settle(page)
      if (phone) {
        expect(await page.evaluate(`document.querySelector('.phone-compose__run')?.getAttribute('aria-description')`)).toContain("Running")
        expect(await page.evaluate(`document.querySelector('.phone-compose__row [aria-label="Voice"]').getBoundingClientRect().height`)).toBe(52)
      }
      await pauseReading(page, width)
      await settle(page)
      await page.evaluate(`window.draft = ${element(draft(phone))}; draft.focus({preventScroll:true})`)
      if (phone) await typeText(page, "keep this draft")
      const measure = async (stage: string) => {
        await settle(page)
        const result = await page.evaluate(`(() => {
          const box = selector => document.querySelector(selector).getBoundingClientRect()
          const track = selector => { const b = box(selector); return [b.x, b.width].map(Math.round) }
          const row = box('[data-message-id="probe_prompt_2"]'), card = box('${card(phone)}'), reader = box('${scroller(phone)}')
          const action = box('${phone ? send : ".composer__actions > :is(.mini-composer__send, .mini-composer__interrupt)"}')
          const overflow = ['html', '${phone ? ".phone" : ".workspace__main"}', '${scroller(phone)}', '${phone ? ".phone-compose__row" : ".composer__body"}'].filter(selector => {
            const node = document.querySelector(selector)
            return node.scrollWidth > node.clientWidth + 1
          })
          const header = (${phone} ? ['.phone__header [aria-label="Back"]', '.phone__heading', '.phone__header [aria-label="More"]', '.phone-compose__row [aria-label="Attach"]']
            : ['.top-bar__switcher', '.top-bar__middle', '.top-bar__mode', '.reader-switch']).map(track)
          return { header, dock: track('${card(phone)}'), transcript: track('${phone ? ".phone-transcript" : ".conversation-pane"}'),
            action: [action.x, action.y, action.width, action.height].map(Math.round), anchor: Math.round(row.top - reader.top),
            visible: row.top >= reader.top && row.bottom <= card.top,
            focused: document.activeElement === window.draft, text: window.draft.value, overflow }
        })()`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) {
          await Bun.write(`${dir}/continuity-${width}-${stage}.json`, JSON.stringify(result))
          await Bun.write(`${dir}/continuity-${width}-${stage}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
        return result
      }
      const initial = await measure("running")
      if (phone) expect(initial).toMatchObject({ text: "keep this draft" })
      await page.evaluate(`transcriptDelta('x'.repeat(256)); remoteReadingTail('progress')`)
      const progress = await measure("progress")
      await page.evaluate(`remoteReadingTail('settle').then(() => remoteReadingTail('idle'))`)
      await until(page, `${phone ? "window.responseStatus() === 'idle' && " : ""}!!${element(send)}`, "Send available at idle")
      const settled = await measure("idle")
      expect(initial).toMatchObject({ visible: true, focused: true, overflow: [] })
      expect(progress).toEqual(initial)
      expect(settled).toEqual(initial)
      expect(await page.evaluate(`${element(send)}.getBoundingClientRect().height >= ${phone ? 52 : 24}`)).toBe(true)
      if (phone) expect(await page.evaluate(`remoteMutationReport().filter(entry => entry.operation === 'session.prompt')`)).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

const scaleText = (page: Page, phone: boolean, scale: number) => page.evaluate(`(() => {
  const root = document.documentElement
  if (${phone}) {
    root.style.fontSize = parseFloat(getComputedStyle(root).fontSize) * ${scale} + 'px'
    return
  }
  for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm', '--yc-size-md']) {
    root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
  }
})()`)

for (const width of [768, 1440]) for (const theme of ["light", "dark"]) {
  test(`Daedalus continuity: floating controls clear live activity in ${theme} at ${width}px (W7)`, async () => {
    const page = await browser.openPage()
    const coarse = width === 768
    const line = element(".transcript-activity__line")
    const controls = ".transcript-navigation__controls--visible"
    const find = named("Find in conversation", controls)
    const reader = element(scroller(false))
    const path = "apps/web/src/remote/ui/transcript-rail.tsx"
    const failures: Record<string, unknown>[] = []
    try {
      await page.setViewport(width, 900)
      await page.setCoarsePointer(coarse)
      await page.setReducedMotion(theme === "light")
      for (const scale of [1, 1.5, 2]) {
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=focus&theme=${theme}`)
        await until(page, `!!${element('[data-message-id="probe_tail"] .transcript-md__code')} && !!${find}`, "running transcript with navigation")
        await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
        await scaleText(page, false, scale)
        await settle(page)
        await page.evaluate(`window.activityFind = ${find}; activityFind.focus({preventScroll:true})`)
        const sample = async (stage: string) => {
          await settle(page)
          await page.evaluate(`new Promise(resolve => {
            const pill = ${element(controls)}, reader = ${reader}
            let last, since = performance.now()
            const frame = now => {
              const position = [reader.scrollTop, reader.scrollHeight, pill.getBoundingClientRect().top].join(':')
              if (position !== last) { last = position; since = now }
              if (now - since >= 250) resolve(true)
              else requestAnimationFrame(frame)
            }
            requestAnimationFrame(frame)
          })`)
          const geometry = await page.evaluate(`(() => {
            const reader = ${reader}, text = ${line}
            const pill = document.querySelector('${controls}'), buttons = [...pill.querySelectorAll('button')]
            const box = node => node.getBoundingClientRect(), nav = box(pill), label = box(text)
            const reserve = box(document.querySelector('.transcript-navigation__activity'))
            const composer = box(document.querySelector('.composer__body'))
            const range = document.createRange()
            range.selectNodeContents(text)
            const words = [...range.getClientRects()].filter(r => r.width > 0)
            const hits = buttons.every(button => {
              const b = box(button)
              return b.width >= ${coarse ? 44 : 36} && b.height >= ${coarse ? 44 : 36} && !button.disabled &&
                button.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2))
            })
            return {
              text: text.innerText, font: getComputedStyle(text).fontSize, focused: document.activeElement === activityFind && activityFind === ${find},
              actions: buttons.map(button => button.ariaLabel), hits,
              fixed: { nav: [nav.x, nav.y, nav.width, nav.height], composer: [composer.x, composer.y, composer.width], slot: [reserve.y, reserve.height] },
              reader: [reader.scrollTop, reader.scrollHeight, reader.clientHeight, getComputedStyle(reader).paddingBottom],
              gap: nav.top - reserve.bottom,
              label: [label.x, label.y, label.width, label.height], words: words.map(r => [r.left, r.top, r.right, r.bottom]),
              clear: words.length > 0 && words.every(r => r.right <= nav.left || r.bottom <= nav.top || r.top >= nav.bottom) &&
                (reserve.bottom <= nav.top || reserve.top >= nav.bottom) && nav.bottom <= box(document.querySelector('.conversation-jump-slot')).top && nav.bottom <= composer.top,
              fits: text.scrollWidth <= text.clientWidth && text.scrollHeight <= text.clientHeight &&
                words.every(r => r.left >= label.left && r.right <= label.right + .5 && r.top >= box(reader).top && r.bottom <= composer.top) &&
                reader.scrollWidth <= reader.clientWidth && document.documentElement.scrollWidth <= innerWidth,
            }
          })()`, decodeRecord)
          const dir = process.env.YCODING_WEB_CAPTURE_DIR
          const name = `activity-${width}-${theme}-${scale}-${stage}`
          if (dir) {
            await Bun.write(`${dir}/${name}.json`, JSON.stringify(geometry))
            await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
          }
          if (!geometry.clear || !geometry.fits) failures.push({ name, ...geometry })
          const actions = ["Find in conversation", "Jump to top", ...(stage === "paused" ? ["Jump to latest"] : [])]
          expect(geometry, name).toMatchObject({ font: `${14 * scale}px`, focused: true, hits: true, actions })
          return geometry
        }
        const elapsed = await sample("elapsed")
        expect(elapsed.text).toMatch(/^\d+m\d{2}s · 5 steps · Writing the answer$/)
        const snapshot = async (reading: boolean) => {
          const now = Date.now() - (reading ? 253_000 : 8_000)
          const content = [{ type: "text", text: "A stable paragraph in the conversation.\n\n".repeat(32) }]
          const tool = { type: "tool", id: "call_read", name: "read", state: { status: "running", input: { path }, content: [] } }
          const messages = [
            { id: "msg_ask", type: "user", text: "Check the navigation.", time: { created: now, consumed: now + 1 } },
            { id: "msg_reply", type: "assistant", agent: "god", model: { id: "gpt-6", providerID: "openai" }, time: { created: now + 2 }, content: reading ? [...content, tool] : content },
          ]
          await page.evaluate(`responseSnapshot(${JSON.stringify(messages)}, [], true)`)
          const activity = reading ? `Reading ${path}` : "Writing the answer"
          await until(page, `${line}?.textContent.endsWith(${JSON.stringify(`1 step · ${activity}`)})`, activity)
          return sample(reading ? "read" : "answer")
        }
        const answer = await snapshot(false)
        const reading = await snapshot(true)
        expect(answer.text).toMatch(/^\d+s · 1 step · Writing the answer$/)
        expect(reading.text).toMatch(/^4m\d{2}s · 1 step · Reading /)
        expect(reading.text).toEndWith(path)
        expect(reading.fixed).toEqual(answer.fixed)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await until(page, `document.activeElement.matches('.conversation-find__field')`, "find opens")
        await page.pressEscape()
        await until(page, `document.activeElement === activityFind && !document.querySelector('.conversation-find')`, "find focus return")
        const restored = await sample("restored")
        expect(restored.fixed).toEqual(reading.fixed)
        expect(restored.reader).toEqual(reading.reader)
        if (scale === 2) {
          const latest = named("Jump to latest", controls)
          await page.wheel(width / 3, 300, 0, -52)
          await until(page, `!!${latest}`, "paused above latest")
          await sample("paused")
          await page.evaluate(`${latest}.focus({ preventScroll: true })`)
          await page.pressKey("Enter", "Enter", 13, "\r")
          await until(page, `!${latest} && ${reader}.scrollTop === ${reader}.scrollHeight - ${reader}.clientHeight`, "returned to latest")
          await page.evaluate(`activityFind.focus({ preventScroll: true })`)
          const returned = await sample("returned")
          expect(returned.fixed).toEqual(restored.fixed)
          expect(returned.reader).toEqual(restored.reader)
        }
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      }
      expect(failures).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [768, 950, 1199, 1200]) {
  test(`Context #14: companion header and keyboard focus fit the reader body at ${width}px`, async () => {
    const page = await browser.openPage()
    const failures = []
    try {
      await page.setViewport(width, 816)
      for (const pointer of ["coarse", "fine"]) for (const scale of [1, 2]) {
        await page.setCoarsePointer(pointer === "coarse")
        await page.setReducedMotion(pointer === "coarse")
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&childTranscript=ready&theme=${pointer === "coarse" ? "light" : "dark"}#screen/14`)
        await until(page, `document.querySelector('#companion-context:not([hidden]) #focus-context-source')?.options.length > 1`, "Context companion")
        await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
        await scaleText(page, false, scale)
        await settle(page)
        const result = await page.evaluate(`(() => {
          const body = document.querySelector('#session-companion-panel > .reader-panel__body')
          const context = body.querySelector('#companion-context'), head = body.querySelector('.companion__header')
          const bounds = body.getBoundingClientRect(), bar = head.getBoundingClientRect()
          const buttons = [...head.querySelectorAll('button')]
          const targets = buttons.map(button => {
            if (!button.disabled) button.focus({preventScroll:true})
            const r = button.getBoundingClientRect(), range = document.createRange()
            range.selectNodeContents(button)
            const word = range.getBoundingClientRect()
            return {
              label: button.innerText, button: [r.left,r.right], word: [word.left,word.right], disabled: button.disabled,
              hit: button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)),
              clear: word.left >= bounds.left && word.right <= bounds.right && r.left >= bounds.left + 4 && r.right <= bounds.right - 4 &&
                (button.disabled || document.activeElement === button && button.matches(':focus-visible')),
            }
          })
          body.scrollLeft = body.scrollWidth
          const goal = buttons[0]
          goal.focus({preventScroll:true})
          const focusInset = goal.getBoundingClientRect().left - bounds.left
          return {
            page: document.documentElement.scrollWidth - innerWidth, body: body.scrollWidth - body.clientWidth, context: context.scrollWidth - context.clientWidth,
            scroll: body.scrollLeft, focusInset, bounds: [bounds.left,bounds.right], bar: [bar.left,bar.right], targets,
            clear: targets.length === 3 && targets.every(t => t.hit && t.clear) && body.scrollWidth === body.clientWidth &&
              document.activeElement === goal && goal.matches(':focus-visible') && focusInset >= 4 &&
              context.scrollWidth === context.clientWidth && bar.left >= bounds.left && bar.right <= bounds.right && document.documentElement.scrollWidth <= innerWidth,
          }
        })()`, decodeRecord)
        const name = `context-header-${width}-${pointer}-${scale}`
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) {
          await Bun.write(`${dir}/${name}.json`, JSON.stringify(result))
          await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
        if (!result.clear) failures.push({ name, ...result })
        await page.pressKey("Tab", "Tab", 9)
        expect(await page.evaluate(`document.activeElement === document.querySelectorAll('#session-companion-panel .companion__header button')[1]`)).toBe(true)
        await page.pressKey("Tab", "Tab", 9, undefined, 8)
        expect(await page.evaluate(`document.activeElement === document.querySelector('#session-companion-panel .companion__header button') &&
          document.querySelector('#session-companion-panel > .reader-panel__body').scrollLeft === 0`)).toBe(true)
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      }
      expect(failures).toEqual([])
    } finally { await page.close() }
  }, 120_000)
}

for (const width of [320, 390, 768, 1200, 1440]) {
  test(`Daedalus continuity: enlarged reader controls stay reachable at ${width}px`, async () => {
    const page = await open(width)
    try {
      const phone = width < 768
      await scaleText(page, phone, 2)
      await settle(page)
      expect(await page.evaluate(`(() => {
        const header = document.querySelector('${phone ? ".phone__header" : ".top-bar"}')
        const controls = [...header.querySelectorAll('a,button')].filter(e => e.offsetWidth > 0)
        const required = ${phone} ? ['[aria-label="Back"]', '[aria-label="Run details"]', '[aria-label="More"]'] : ['.top-bar__switcher', '.reader-switch button']
        return header.scrollWidth <= header.clientWidth && required.every(selector => controls.includes(header.querySelector(selector))) && controls.every(control => {
            control.focus({preventScroll:true})
            control.scrollIntoView({block:'nearest', inline:'nearest', behavior:'instant'})
            const b = control.getBoundingClientRect()
            return document.activeElement === control && b.width >= ${phone ? 44 : 24} && b.height >= ${phone ? 44 : 24} &&
              control.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2))
          })
      })()`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
}

async function deliveryGeometry(page: Page, coarse: boolean, name: string) {
  const measure = () => page.evaluate(`(() => {
    const footer = document.querySelector('.composer-toolbar__items')
    const toggle = footer.querySelector('.composer__delivery-toggle')
    const picker = footer.querySelector('[role="combobox"][aria-label="Agent"]')
    const button = toggle.getBoundingClientRect(), agent = picker.getBoundingClientRect(), bar = footer.getBoundingClientRect()
    const range = document.createRange()
    range.selectNodeContents(toggle)
    const word = range.getBoundingClientRect(), style = getComputedStyle(toggle)
    const hit = (node, box) => node.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2))
    return {
      text: toggle.innerText.trim(), label: toggle.ariaLabel, pressed: toggle.ariaPressed,
      x: button.left + button.width / 2, y: button.top + button.height / 2,
      font: style.fontSize, lineHeight: style.lineHeight,
      barY: [bar.top, bar.bottom], buttonY: [button.top, button.bottom], wordY: [word.top, word.bottom],
      button: [button.left, button.right], word: [word.left, word.right], agent: [agent.x, agent.y, agent.width, agent.height],
      size: Math.min(button.width, button.height, agent.width, agent.height),
      hits: hit(toggle, button) && hit(picker, agent) && !toggle.disabled && !picker.disabled,
      fits: range.getClientRects().length === 1 && word.width > 0 && word.height > 0 &&
        word.left >= button.left && word.right <= button.right && word.top >= bar.top && word.bottom <= bar.bottom &&
        word.right < agent.left && button.right <= agent.left,
    }
  })()`, decodeRecord)
  const before = await measure()
  const toggle = async () => {
    const x = decodeNumber(before.x), y = decodeNumber(before.y)
    if (coarse) {
      await page.touch("touchStart", x, y)
      await page.touch("touchEnd")
      await until(page, `!document.querySelector('.composer__delivery-toggle:active')`, "delivery press released")
    }
    if (!coarse) {
      await page.mouse("mousePressed", x, y)
      await page.mouse("mouseReleased", x, y)
      await page.mouse("mouseMoved", 1, 1)
    }
    await settle(page)
    return measure()
  }
  const queued = await toggle()
  const output = process.env.YCODING_WEB_CAPTURE_DIR
  if (output) await Bun.write(`${output}/delivery-${name}-queue.png`, Buffer.from(await page.screenshot(), "base64"))
  const restored = await toggle()
  const states = [before, queued, restored]
  if (output) await Bun.write(`${output}/delivery-${name}.json`, JSON.stringify(states))
  expect(before, name).toMatchObject({ text: "steer", label: "Steer mode; switch to Queue", pressed: "false" })
  expect(queued, name).toMatchObject({ text: "queue", label: "Queue mode; switch to Steer", pressed: "true" })
  expect(restored, name).toEqual(before)
  for (const state of states) {
    expect(state, name).toMatchObject({ agent: before.agent, x: before.x, y: before.y, hits: true })
    expect(decodeNumber(state.size), name).toBeGreaterThanOrEqual(coarse ? 44 : 24)
  }
  return states.filter(state => !state.fits).map(state => ({ name, ...state }))
}

for (const route of ["focus", "context", "office", "sessions"]) for (const width of [320, 390, 768, 1440]) {
  if (route === "office" && width < 768) continue
  test(`Daedalus footer: Commands and neighbors fit before focus in ${route} at ${width}px`, async () => {
    const page = await browser.openPage()
    const phone = width < 768
    const chat = route === "focus" || route === "context"
    const host = phone ? ".phone__header" : chat ? ".composer-toolbar__items" : ".status-footer--standalone"
    const trigger = phone ? '[aria-label="Find screens"]' : '[data-key="commands"]'
    const palette = 'dialog[open][aria-label="Command palette"]'
    const paletteFocus = `document.activeElement === ${element(`${palette} #command-palette-input[role="combobox"]`)}`
    const view = route === "sessions" ? "view=sessions" : route === "office" ? "view=chat&presentation=office" : `view=chat&sessionView=focus${route === "context" ? "&footerContext=1" : ""}`
    const overlaps = []
    try {
      await page.setViewport(width, width < 768 ? 844 : 900)
      await page.setCoarsePointer(width <= 820)
      for (const theme of ["light", "dark"]) for (const scale of [1, 1.5, 2]) {
        await page.setReducedMotion(theme === "light")
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${view}&team=two&transcriptProbe=1&theme=${theme}`)
        const initialHost = phone ? chat ? '.phone-compose__row' : '.phone__tabs' : `${host} ${trigger}`
        await until(page, `!!${element(initialHost)}`, "footer")
        if (!phone && route === "context") await until(page, `document.querySelector('${host} .composer__context-trigger')?.textContent === "ctx 29%"`, "reported context")
        await page.evaluate(`(() => {
          document.querySelector('.fixture__banner')?.remove()
          document.querySelector('.fixture__controls')?.remove()
          document.querySelector('.fixture').style.height = '100dvh'
        })()`)
        await scaleText(page, phone, scale)
        await settle(page)
        if (phone) {
          const focus = chat ? phoneSheets.changes.trigger : `${host} ${trigger}`
          expect(await page.evaluate(`(() => {
            const bar = ${element(initialHost)}
            const controls = [...bar.querySelectorAll('button,textarea')]
            return bar.scrollWidth <= bar.clientWidth && bar.scrollLeft === 0 && controls.length === ${chat ? 3 : 5} && controls.every(control => {
              const b = control.getBoundingClientRect()
              return b.width >= 44 && b.height >= 44 && b.left >= 0 && b.right <= innerWidth && b.bottom <= innerHeight &&
                control.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2))
            })
          })()`), `${route} ${theme} ×${scale}`).toBe(true)
          await page.evaluate(`${element(focus)}.focus({preventScroll:true})`)
          const routeBefore = await page.evaluate(screen, decodeString)
          await page.pressKey("k", "KeyK", 75, undefined, 2)
          await until(page, paletteFocus, "Commands shortcut")
          expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length === 1 &&
            !!${element(`${palette} #command-palette-list [role="option"]`)} && !${element(searchBox)}`)).toBe(true)
          expect(await page.evaluate(screen)).toBe(routeBefore)
          await dismissSheet(page, focus)
          expect(await page.evaluate(screen)).toBe(routeBefore)
          await idle(page)
          if (chat) {
            await openSheet(page, "changes")
            await tap(page, named("Find screens", sheet("changes")))
            const finder = 'dialog.phone-sheet[open][aria-label="Find screens"]'
            await until(page, `document.activeElement === ${element(`${finder} ${searchBox}`)}`, "Find screens sheet")
            expect(await page.evaluate(screen)).toBe(routeBefore)
            await dismissSheet(page, focus)
            await idle(page)
            await openSheet(page, "changes")
            await tap(page, named("More tools", sheet("changes")))
            await until(page, `${screen} === 'more'`, "chat tools")
            await idle(page)
          }
        }
        await until(page, `!!${element(`${host} ${trigger}`)}`, `${trigger} after scaling`)
        const geometry = await page.evaluate(`(() => {
          const bar = document.querySelector('${host}')
          const button = bar.querySelector('${trigger}')
          const box = button.getBoundingClientRect()
          const controls = [...bar.querySelectorAll('button')].filter(b => b.checkVisibility({visibilityProperty:true}))
          const missed = controls.filter(b => {
            const r = b.getBoundingClientRect(), bounds = bar.getBoundingClientRect()
            return ${phone} && (r.width < 44 || r.height < 44) || r.left < bounds.left - .5 || r.right > bounds.right + .5 ||
              !b.contains(document.elementFromPoint(r.left + r.width/2, r.top + r.height/2))
          }).map(b => b.ariaLabel ?? b.innerText)
          return { missed, scroll: bar.scrollLeft, visible: controls.includes(button), x: box.left + box.width/2, y: box.top + box.height/2 }
        })()`, (value) => {
          const record = decodeRecord(value)
          return { ...record, x: decodeNumber(record.x), y: decodeNumber(record.y) }
        })
        const output = process.env.YCODING_WEB_CAPTURE_DIR
        if (output) {
          const stem = `${output}/footer-${route}-${width}-${theme}-${scale}`
          await Bun.write(`${stem}.json`, JSON.stringify(geometry))
          await Bun.write(`${stem}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
        expect(geometry, `${theme} ×${scale}`).toMatchObject({ missed: [], scroll: 0, visible: true })
        if (!phone && chat) overlaps.push(...await deliveryGeometry(page, width === 768, `${route}-${width}-${theme}-${scale}`))
        await page.mouse("mousePressed", geometry.x, geometry.y)
        await page.mouse("mouseReleased", geometry.x, geometry.y)
        const input = phone ? `${screen} === 'search' && document.activeElement === ${element(searchBox)} && !${element(palette)}` : paletteFocus
        await until(page, input, phone ? "Find screens page" : "palette input")
        if (phone && route === "context") {
          await idle(page)
          await typeText(page, "Context window")
          await tap(page, element('button[data-destination="context"]'))
          await until(page, `${screen} === 'context' && document.querySelector('.pd-context [aria-label="29% used"]')?.textContent === '29%'`, "reported context")
          await page.pressEscape()
          await until(page, `${input} && document.activeElement.value === 'Context window'`, "return to Find screens query")
        }
        await page.pressEscape()
        await until(page, `document.activeElement === ${element(`${host} ${trigger}`)}`, `${trigger} focus return`)
        if (phone && chat) {
          await page.pressEscape()
          await until(page, `${screen} === 'focus' && document.activeElement === ${element(phoneSheets.changes.trigger)}`, "chat focus return")
        }
      }
      if (!phone && chat) expect(overlaps).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

for (const reduce of [false, true]) {
  test(`Daedalus continuity: switching views slides the incoming view in tab order without moving layout boxes${reduce ? " (reduced motion)" : ""} (W171)`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.setReducedMotion(reduce)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus")
      await settle(page)
      const pane = `(() => ['.conversation-pane', '.top-bar', '.atelier-tabs', '.composer--footer .composer__body'].map(selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round).join() }).join(' / '))()`
      const chrome = `(() => ['.top-bar', '.atelier-tabs'].map(selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round).join() }).join(' / '))()`
      const before = await page.evaluate(pane, decodeString)
      const arrival = (selector: string, name: string) => `(() => {
        const node = document.querySelector('${selector}')
        const animation = node?.getAnimations().find(item => item.animationName === '${name}')
        if (!animation) return 'none'
        animation.pause(); animation.currentTime = 0
        const start = getComputedStyle(node).translate
        animation.finish()
        return start + '|' + getComputedStyle(node).translate
      })()`
      await page.evaluate(`document.querySelector('#atelier-tab-timeline').click()`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__row')`, "timeline rows")
      const forward = await page.evaluate(arrival(".timeline-view .swimlanes__row", "sheet-rise"))
      await settle(page)
      const timeline = await page.evaluate(chrome, decodeString)
      await page.evaluate(`document.querySelector('#atelier-tab-focus').click()`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript')`, "focus again")
      const backward = await page.evaluate(arrival(".transcript-navigation .transcript", "view-arrive"))
      await settle(page)
      expect(forward).toBe(reduce ? "none" : "12px 4px|none")
      expect(backward).toBe(reduce ? "none" : "-12px|none")
      expect(await page.evaluate(pane, decodeString)).toBe(before)
      expect(before.split(' / ').slice(1, 3).join(' / ')).toBe(timeline)
    } finally { await page.close() }
  }, 240_000)
}

for (const reduce of [false, true]) {
  test(`Daedalus continuity: rapid view switching and mid-transition reversal settle on the last tab without stale entrances or moved boxes${reduce ? " (reduced motion)" : ""}`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.setReducedMotion(reduce)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus")
      await settle(page)
      const boxes = `(() => ['.conversation-pane', '.top-bar', '.atelier-tabs', '.composer--footer .composer__body'].map(selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round).join() }).join(' / '))()`
      const before = await page.evaluate(boxes, decodeString)
      const draft = "keep this draft"
      await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.focus(); document.execCommand('insertText', false, ${JSON.stringify(draft)}) })()`)
      const sequence = ["timeline", "board", "focus", "timeline", "focus", "board", "timeline"]
      const trail: string[] = []
      for (const view of sequence) {
        await page.evaluate(`document.querySelector('#atelier-tab-${view}').click()`)
        await Bun.sleep(40)
        trail.push(await page.evaluate(`(() => { const animations = document.getAnimations().filter(a => a.playState === 'running'); const chrome = ['.top-bar', '.atelier-tabs'].map(selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round).join() }).join(' / '); return chrome })()`, decodeString))
      }
      expect(trail.join("\n")).toBe(trail.map(() => trail[0]).join("\n"))
      await until(page, `document.querySelector('#atelier-tab-timeline')?.getAttribute('aria-selected') === 'true' && !!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__row')`, "final timeline")
      await settle(page)
      expect(await page.evaluate(`document.querySelectorAll('.conversation-pane').length`, decodeNumber)).toBe(1)
      expect(await page.evaluate(`['board', 'focus'].some(view => document.querySelector('.conversation-pane[data-session-view="' + view + '"]'))`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('.composer__input').value ?? document.querySelector('.composer__input').textContent`, decodeString)).toContain(draft)
      const settled = await page.evaluate(`(() => { const rows = [...document.querySelectorAll('.timeline-view .swimlanes__row')]; return rows.length > 0 && rows.every(row => getComputedStyle(row).opacity === '1' && getComputedStyle(row).translate === 'none') && document.getAnimations().filter(a => a.effect.getTiming().iterations === 1 && a.playState === 'running').length === 0 })()`)
      expect(settled).toBe(true)
      await page.evaluate(`document.querySelector('#atelier-tab-focus').click()`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus restored")
      await settle(page)
      expect(await page.evaluate(boxes, decodeString)).toBe(before)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-navigation__item.motion-enter').length`, decodeNumber)).toBe(0)
    } finally { await page.close() }
  }, 240_000)
}

test("Daedalus continuity: the Settings Animations switch ends tab motion at once, keeps the reader, draft and boxes, and the next tab change honours it", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 1000)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus")
    await settle(page)
    const boxes = `(() => ['.conversation-pane', '.top-bar', '.atelier-tabs', '.composer--footer .composer__body'].map(selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round).join() }).join(' / '))()`
    const running = `document.getAnimations().filter(a => a.playState === 'running' && a.effect.getTiming().iterations === 1).length`
    const before = await page.evaluate(boxes, decodeString)
    const draft = "keep this draft"
    await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.focus(); document.execCommand('insertText', false, ${JSON.stringify(draft)}) })()`)
    expect(await page.evaluate(`document.documentElement.dataset.animations`, decodeString)).toBe("on")
    await page.setAnimationPlaybackRate(0.05)
    await page.evaluate(`document.querySelector('#atelier-tab-timeline').click()`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__row')`, "timeline rows")
    expect(await page.evaluate(running, decodeNumber)).toBeGreaterThan(0)
    await openSettings(page)
    await until(page, `location.pathname === '/remote/settings' && !!document.querySelector('button[aria-label="Animations"]')`, "Settings")
    await page.evaluate(`document.querySelector('button[aria-label="Animations"]').click()`)
    await until(page, `document.documentElement.dataset.animations === 'off' && document.querySelector('button[aria-label="Animations"]').getAttribute('aria-checked') === 'false'`, "animations off")
    await page.setAnimationPlaybackRate(1)
    await until(page, `${running} === 0`, "tab motion ended")
    await page.evaluate(`history.back()`)
    await until(page, `location.pathname !== '/remote/settings' && !!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__row')`, "timeline restored")
    await settle(page)
    expect(await page.evaluate(`document.querySelector('#atelier-tab-timeline').getAttribute('aria-selected')`, decodeString)).toBe("true")
    expect(await page.evaluate(`document.querySelectorAll('.conversation-pane').length`, decodeNumber)).toBe(1)
    expect(await page.evaluate(`document.querySelector('.composer__input').value ?? document.querySelector('.composer__input').textContent`, decodeString)).toContain(draft)
    const rows = `(() => { const rows = [...document.querySelectorAll('.timeline-view .swimlanes__row')]; return rows.length > 0 && rows.every(row => getComputedStyle(row).opacity === '1' && getComputedStyle(row).translate === 'none') })()`
    expect(await page.evaluate(rows)).toBe(true)
    await page.evaluate(`document.querySelector('#atelier-tab-focus').click()`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus after off")
    expect(await page.evaluate(`document.getAnimations().filter(a => a.playState === 'running' && a.effect.getTiming().iterations === 1 && /sheet-rise|view-arrive/.test(a.animationName ?? '')).length`, decodeNumber)).toBe(0)
    await settle(page)
    expect(await page.evaluate(boxes, decodeString)).toBe(before)
    await openSettings(page)
    await until(page, `location.pathname === '/remote/settings' && !!document.querySelector('button[aria-label="Animations"]')`, "Settings again")
    await page.evaluate(`document.querySelector('button[aria-label="Animations"]').click()`)
    await until(page, `document.documentElement.dataset.animations === 'on'`, "animations on")
    await page.evaluate(`history.back()`)
    await until(page, `location.pathname !== '/remote/settings' && !!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus restored")
    await settle(page)
    await page.evaluate(`document.querySelector('#atelier-tab-timeline').click()`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="timeline"] .swimlanes__row')`, "timeline with motion")
    expect(await page.evaluate(running, decodeNumber)).toBeGreaterThan(0)
    await settle(page)
    expect((await page.evaluate(boxes, decodeString)).split(" / ").slice(1, 3)).toEqual(before.split(" / ").slice(1, 3))
  } finally { await page.close() }
}, 240_000)

test("Daedalus continuity: a panel divider follows the pointer directly through a drag reversal and restores width exactly", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 1000)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark`)
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus")
    await page.evaluate(`document.querySelector('[aria-controls="reader-sessions"]').click()`)
    await until(page, `!!document.querySelector('#reader-sessions [data-resize="divider"]')`, "sessions divider")
    await settle(page)
    const width = () => page.evaluate(`document.querySelector('#reader-sessions').getBoundingClientRect().width`, decodeNumber)
    const handle = await page.evaluate(`(() => { const b = document.querySelector('#reader-sessions [data-resize="divider"]').getBoundingClientRect(); const edge = document.querySelector('#reader-sessions').dataset.edge; return { x: b.x + b.width / 2, y: b.y + b.height / 2, edge } })()`, (value) => { const r = decodeRecord(value); return { x: decodeNumber(r["x"]), y: decodeNumber(r["y"]), edge: decodeString(r["edge"]) } })
    const sign = handle.edge === "right" ? -1 : 1
    const start = await width()
    await page.mouse("mouseMoved", handle.x, handle.y)
    await page.mouse("mousePressed", handle.x, handle.y)
    const samples: number[] = []
    for (const offset of [20, 40, 60, 30, 0, -20, 0]) {
      await page.mouse("mouseMoved", handle.x + offset, handle.y, true)
      await Bun.sleep(30)
      samples.push(Math.round(await width()))
    }
    await page.mouse("mouseReleased", handle.x, handle.y)
    expect(samples[0]).toBe(Math.round(start + sign * 20))
    expect(samples[1]).toBe(Math.round(start + sign * 40))
    expect(samples[2]).toBe(Math.round(start + sign * 60))
    expect(samples[3]).toBe(Math.round(start + sign * 30))
    expect(samples[4]).toBe(Math.round(start))
    expect(samples[6]).toBe(Math.round(start))
    expect(await page.evaluate(`document.getAnimations().filter(a => a.playState === 'running' && a.effect?.target?.closest?.('#reader-sessions')).length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 240_000)
