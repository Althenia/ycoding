import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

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
  await until(page, `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] :is(.transcript-message, .swimlanes__card)')`, mode)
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

const checkHeader = async (page: Page) => {
  await settle(page)
  expect(await page.evaluate(`(() => {
    const bar = document.querySelector('.top-bar')
    const boxes = [...bar.querySelectorAll('button, .top-bar__brand, .remote-connection')].map(node => node.getBoundingClientRect()).filter(b => b.width > 0)
    return bar.scrollWidth <= bar.clientWidth && boxes.every((a, i) => a.left >= 0 && a.right <= innerWidth && boxes.slice(i + 1).every(b =>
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
    })()`) as {
      inspectorWidth: number
      inspectorLeft: number
      headingRight: number
      headingClear: boolean
      followRight: number
      followClear: boolean
      followHit: boolean
      historyRight: number | null
      historyClear: boolean
      historyHit: boolean
      allCardsClear: boolean
      visibleCardsHit: boolean
      scrollY: number
      overflowX: boolean
      cards: Array<{ title: string | undefined; right: number; visible: boolean; clear: boolean; hitTestable: boolean }>
    }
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

for (const width of [320, 390]) {
  test(`Reading Room phone ${width}px has a single Panels control, inset sheets and focus return`, async () => {
    const page = await open(width)
    try {
      await checkHeader(page)
      expect(await page.evaluate(`document.querySelector('.reader-switch__menu').getBoundingClientRect().height >= 44 && !document.querySelector('.reader-switch__options')`)).toBe(true)
      for (const panel of ["sessions", "changes"]) {
        await click(page, ".reader-switch__menu")
        await click(page, `[aria-controls="reader-${panel}"]`)
        await until(page, `!!document.querySelector('dialog[open] #reader-${panel} ${panel === "sessions" ? ".session-search" : ".file-change-card"}')`, panel)
        await settle(page)
        expect(await page.evaluate(`(() => {
          const field = document.querySelector('.reader-sheet :is(.session-search, .file-change-card)').getBoundingClientRect()
          return field.left >= 12 && field.right <= innerWidth - 12 && document.documentElement.scrollWidth <= innerWidth
        })()`)).toBe(true)
        await page.pressEscape()
        await until(page, `!document.querySelector('.reader-sheet') && document.activeElement === document.querySelector('.reader-switch__menu')`, "focus return to Panels")
      }
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [1440, 390]) for (const mode of ["focus", "timeline"]) for (const choice of ["open", "closed"]) {
  for (const side of mode === "focus" ? ["sessions", "changes"] : ["sessions"]) test(`${mode} keeps explicit ${side} ${choice} intent and keyboard focus across live updates at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      const phone = width < 768
      if (phone) await page.setMobileViewport(width, 844)
      if (!phone) await page.setViewport(width, 900)
      await page.setReducedMotion(phone)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=${mode}&theme=${phone ? "light" : "dark"}`)
      await until(page, `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] :is(.transcript-message, .swimlanes__card)')`, mode)
      const toggle = `[aria-controls="reader-${side}"]`
      const opener = phone ? ".reader-switch__menu" : toggle
      const search = side === "sessions" ? '#reader-sessions input[type="search"]' : '#reader-changes [role="tab"][aria-selected="true"]'
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      if (mode === "focus") await until(page, `!!document.querySelector('[data-message-id="probe_tail"] .transcript-md__code')`, "live assistant")
      await settle(page)
      if (mode === "focus" && side === "changes") {
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); root.scrollTop=440 })()`)
        await page.evaluate(`new Promise(resolve => {
          const root = document.querySelector('.workspace__scroll')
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
      if (phone) await click(page, opener)
      await click(page, toggle)
      await until(page, `!!document.querySelector('${search}')`, "panel control")
      await settle(page)
      await page.evaluate(`document.querySelector('${search}').focus()`)
      if (choice === "closed") {
        await page.pressEscape()
        await until(page, `!document.querySelector('#reader-${side}') && document.activeElement === document.querySelector('${opener}')`, "focus return")
      }
      await page.evaluate(`window.intentFocus = document.activeElement; window.intentRoot = document.querySelector('.conversation-pane')`)
      const sample = async (stage: string) => {
        await settle(page)
        const output = process.env.YCODING_WEB_CAPTURE_DIR
        const result = await page.evaluate(`(() => {
          const panel = document.querySelector('#reader-${side}')
          const box = selector => { const b = document.querySelector(selector).getBoundingClientRect(); return [b.x, b.width] }
          const scroll = document.querySelector('.workspace__scroll')
          const row = scroll.querySelector('[data-message-id="probe_prompt_2"]')
          const anchor = '${mode}' === 'focus' && '${side}' === 'changes' ? [row?.dataset.messageId, Math.round(row?.getBoundingClientRect().top - scroll.getBoundingClientRect().top)] : undefined
          return { width: panel?.getBoundingClientRect().width ?? 0, sameRoot: window.intentRoot === document.querySelector('.conversation-pane'), focused: document.activeElement === window.intentFocus && document.activeElement !== document.body, path: location.pathname, viewport: innerWidth, transcript: box('.conversation-pane'), composer: box('.composer__body'), anchor }
        })()`)
        if (output) {
          const stem = `${output}/${mode}-${width}-${choice}-${side}-${stage}`
          await Bun.write(`${stem}.png`, Buffer.from(await page.screenshot(), "base64"))
          const scrollTop = await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`)
          await Bun.write(`${stem}.json`, JSON.stringify({ result, scrollTop }))
        }
        return result
      }
      const before = await sample("initial")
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
        await until(page, `!document.querySelector('.composer-glow')`, "execution settled")
        expect(await sample("idle")).toEqual(before)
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
    await until(page, `!!document.querySelector('.reader-switch__menu') && !${panel}`, "closed phone layout")
    await click(page, ".reader-switch__menu")
    await click(page, toggle)
    await until(page, `!!document.querySelector('dialog[open] #reader-sessions')`, "phone sheet")
    await page.setViewport(768, 900)
    await until(page, `!document.querySelector('.reader-switch__menu') && !!${panel} && !document.querySelector('dialog[open] #reader-sessions')`, "restored desktop layout")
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
          const scroller = document.querySelector('.workspace__scroll')
          return { transcript: box('.conversation-pane'), composer: box('.composer--footer .composer__body'), scroll: Math.round(scroller.scrollTop) }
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
      for (const side of ["sessions", "changes"]) {
        if (phone) await click(page, ".reader-switch__menu")
        await click(page, `[aria-controls="reader-${side}"]`)
        await until(page, `!!document.querySelector('#reader-${side}')`, side)
        samples.push(await observe(side))
        if (side === "changes" && phone) {
          const sheet = await page.evaluate(`(() => {
            const node = document.querySelector('.reader-sheet .overlay__surface'), panel = node.getBoundingClientRect(), view = visualViewport
            return { width:Math.round(panel.width), left:Math.round(panel.left), bottom:Math.round(view.height - panel.bottom), share:Math.round(panel.height / view.height * 10) / 10, rounded:parseFloat(getComputedStyle(node).borderTopLeftRadius)>0 }
          })()`)
          expect(sheet).toEqual({ width, left:0, bottom:0, share:0.6, rounded:true })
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
        await page.pressEscape()
        await until(page, `!document.querySelector('#reader-${side}')`, "panel dismissed")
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
      await page.setViewport(width, 900)
      await page.setReducedMotion(width === 390)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&review=1&deferred=1&sessionView=focus&theme=${width === 390 ? "light" : "dark"}`)
      await until(page, `document.querySelector('.top-bar__review')?.textContent.trim() === 'review 5' && !!document.querySelector('[data-message-id="probe_tail"]')`, "five pending reviews")
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await settle(page)
      const capture = async (stage: string) => {
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/defer-${width}-${stage}.png`, Buffer.from(await page.screenshot(), "base64"))
      }
      await capture("open")
      expect(await page.evaluate(`document.querySelectorAll('#pending-requests [data-review-item], .decision-dock__collapsed').length`)).toBe(0)
      await page.wheel(width / 2, 300, 0, -300)
      await until(page, `document.querySelector('.workspace__scroll').scrollTop + 100 < document.querySelector('.workspace__scroll').scrollHeight - document.querySelector('.workspace__scroll').clientHeight`, "paused reader")
      await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 440`)
      await until(page, `!!document.querySelector('[data-message-id="probe_prompt_2"]')`, "reading anchor")
      await page.evaluate(`window.draft = document.querySelector('.composer-resident textarea'); draft.focus({preventScroll:true}); draft.value = 'Independent draft'; draft.dispatchEvent(new InputEvent('input', {bubbles:true}))`)
      const sample = async (stage: string) => {
        await settle(page)
        const result = await page.evaluate(`(() => {
          const box = selector => document.querySelector(selector).getBoundingClientRect()
          const c = box('.composer--footer .composer__body'), r = box('[data-message-id="probe_prompt_2"]'), s = box('.workspace__scroll')
          return {composer:[c.x,c.y,c.width,c.height].map(Math.round), anchor:Math.round(r.top-s.top), draft:draft.value, focused:document.activeElement===draft,
            visible:r.top>=s.top && r.bottom<=c.top, overflow:document.documentElement.scrollWidth>innerWidth+1,
            docks:document.querySelectorAll('#pending-requests [data-review-item], .decision-dock__collapsed').length}
        })()`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/defer-${width}-${stage}.json`, JSON.stringify(result))
        return result
      }
      const before = await sample("before")
      expect(before).toMatchObject({ focused: true, visible: true, draft: "Independent draft", overflow: false, docks: 0 })
      await page.evaluate(`transcriptDelta('x'.repeat(256)); remoteReadingTail('progress')`)
      expect(await sample("stream")).toEqual(before)
      await page.evaluate(`window.headCount = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
      await until(page, `remoteOperationReport().operations['session.snapshot'] > window.headCount && document.querySelector('.top-bar__review')?.textContent.trim() === 'review 5'`, "reconnected reviews")
      expect(await sample("reconnect")).toEqual(before)
      await page.evaluate(`remoteSetDefer(false)`)
      await until(page, `!!document.querySelector('#pending-requests [data-review-item]')`, "ordinary dock when off")
      await page.pressEscape()
      await until(page, `!!document.querySelector('.decision-dock__collapsed')`, "collapsed dock")
      const interrupts = () => page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.interrupt').length`)
      expect(await interrupts()).toBe(0)
      await page.pressEscape()
      await until(page, `remoteMutationReport().some(entry=>entry.operation==='session.interrupt')`, "second Escape interrupt")
      await settle(page)
      expect(await interrupts()).toBe(1)
      await page.evaluate(`remoteSetDefer(true)`)
      await until(page, `!document.querySelector('#pending-requests [data-review-item], .decision-dock__collapsed')`, "stale dock removed")
      expect(await sample("toggle")).toEqual(before)
      await page.evaluate(`document.querySelector('.top-bar__review').click()`)
      await until(page, `document.querySelectorAll('.review-box [data-review-row]').length === 5`, "manual review list")
      await page.evaluate(`document.querySelector('.review-box [data-review-row="rvw_delete"]').click()`)
      await settle(page)
      await capture("manual")
      expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide')`)).toEqual([])
      await page.evaluate(`[...document.querySelectorAll('.review-box [data-review-item="rvw_delete"] button')].find(b=>b.textContent.trim()==='Deny').click()`)
      await until(page, `document.querySelectorAll('.review-box [data-review-row]').length === 4`, "one explicit decision")
      expect(await page.evaluate(`remoteMutationReport().filter(entry=>entry.operation==='session.review.decide').map(entry=>entry.input)`)).toEqual([{ itemID: "rvw_delete", decision: { kind: "guardrail", reply: "reject" } }])
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [390, 768, 1440]) {
  test(`Daedalus continuity: keep the reader, draft and actions in place at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 900)
      await page.setReducedMotion(width === 390)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=focus&theme=${width === 1440 ? "dark" : "light"}`)
      await until(page, `!!document.querySelector('[data-message-id="probe_tail"] .transcript-md__code')`, "streaming reply", 45_000)
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await settle(page)
      await page.wheel(width / 2, 300, 0, -300)
      await until(page, `document.querySelector('.workspace__scroll').scrollTop + 100 < document.querySelector('.workspace__scroll').scrollHeight - document.querySelector('.workspace__scroll').clientHeight`, "paused reader")
      await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 440`)
      await until(page, `!!document.querySelector('[data-message-id="probe_prompt_2"]')`, "anchor mounted")
      await settle(page)
      await page.evaluate(`window.draft = document.querySelector('.composer-resident textarea'); draft.focus({preventScroll:true})`)
      const measure = async (stage: string) => {
        await settle(page)
        const result = await page.evaluate(`(() => {
          const box = selector => document.querySelector(selector).getBoundingClientRect()
          const track = selector => { const b = box(selector); return [b.x, b.width].map(Math.round) }
          const row = box('[data-message-id="probe_prompt_2"]'), card = box('.composer--footer .composer__body')
          const action = box('.composer__actions > :is(.mini-composer__send, .mini-composer__interrupt)')
          const overflow = ['html', '.workspace__main', '.workspace__scroll', '.composer__body'].filter(selector => {
            const node = document.querySelector(selector)
            return node.scrollWidth > node.clientWidth + 1
          })
          const header = ['.top-bar__switcher', '.top-bar__middle', '.top-bar__mode', '.reader-switch'].map(track)
          return { header, dock: track('.composer--footer .composer__body'), transcript: track('.conversation-pane'),
            action: [action.x, action.y, action.width, action.height].map(Math.round), anchor: Math.round(row.top - box('.workspace__scroll').top),
            visible: row.top >= box('.workspace__scroll').top && row.bottom <= card.top,
            focused: document.activeElement === window.draft, overflow }
        })()`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) {
          await Bun.write(`${dir}/continuity-${width}-${stage}.json`, JSON.stringify(result))
          await Bun.write(`${dir}/continuity-${width}-${stage}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
        return result
      }
      const initial = await measure("running")
      await page.evaluate(`transcriptDelta('x'.repeat(256)); remoteReadingTail('progress')`)
      const progress = await measure("progress")
      await page.evaluate(`remoteReadingTail('settle').then(() => remoteReadingTail('idle'))`)
      await until(page, `!!document.querySelector('.composer__actions .mini-composer__send')`, "Send replaces Stop")
      const idle = await measure("idle")
      expect(initial).toMatchObject({ visible: true, focused: true, overflow: [] })
      expect(progress).toEqual(initial)
      expect(idle).toEqual(initial)
      expect(await page.evaluate(`document.querySelector('.composer__actions .mini-composer__send').getBoundingClientRect().height >= ${width < 768 ? 44 : 24}`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
}

for (const width of [320, 390, 768, 1200, 1440]) {
  test(`Daedalus continuity: enlarged reader controls stay reachable at ${width}px`, async () => {
    const page = await open(width)
    try {
      await page.evaluate(`(() => {
        const root = document.documentElement
        for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm', '--yc-size-md']) {
          root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * 2 + 'px')
        }
      })()`)
      await settle(page)
      expect(await page.evaluate(`(() => {
        const header = document.querySelector('.top-bar')
        const controls = [...header.querySelectorAll('a,button')].filter(e => e.offsetWidth > 0)
        return header.scrollWidth <= header.clientWidth && controls.includes(header.querySelector('.top-bar__switcher')) &&
          controls.some(e => e.closest('.reader-switch')) && controls.every(control => {
            control.focus({preventScroll:true})
            control.scrollIntoView({block:'nearest', inline:'nearest', behavior:'instant'})
            const b = control.getBoundingClientRect()
            return document.activeElement === control && b.width >= 24 && b.height >= 24 &&
              control.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2))
          })
      })()`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
}

for (const route of ["focus", "context", "office", "sessions"]) for (const width of [320, 390, 768, 1440]) {
  if (route === "office" && width < 768) continue
  test(`Daedalus footer: Commands and neighbors fit before focus in ${route} at ${width}px`, async () => {
    const page = await browser.openPage()
    const host = route === "focus" || route === "context" ? ".composer-toolbar__items" : ".status-footer--standalone"
    const view = route === "sessions" ? "view=sessions" : route === "office" ? "view=chat&presentation=office" : `view=chat&sessionView=focus${route === "context" ? "&footerContext=1" : ""}`
    try {
      await page.setViewport(width, width < 768 ? 844 : 900)
      await page.setCoarsePointer(width <= 820)
      for (const theme of ["light", "dark"]) for (const scale of [1, 1.5, 2]) {
        await page.setReducedMotion(theme === "light")
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${view}&team=two&transcriptProbe=1&theme=${theme}`)
        await until(page, `!!document.querySelector('${host} [data-key="commands"]')`, "footer")
        if (route === "context") await until(page, `document.querySelector('${host} .composer__context-trigger')?.textContent === "ctx 29%"`, "reported context")
        await page.evaluate(`(() => {
          document.querySelector('.fixture__banner')?.remove()
          document.querySelector('.fixture__controls')?.remove()
          document.querySelector('.fixture').style.height = '100dvh'
          const root = document.documentElement
          for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm', '--yc-size-md']) {
            root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
          }
        })()`)
        await settle(page)
        await until(page, `!!document.querySelector('${host} [data-key="commands"]')`, "footer after scaling")
        const geometry = await page.evaluate(`(() => {
          const bar = document.querySelector('${host}')
          const cmd = bar.querySelector('[data-key="commands"]')
          const box = cmd.getBoundingClientRect()
          const controls = [...bar.querySelectorAll('button')].filter(b => b.checkVisibility({visibilityProperty:true}))
          const missed = controls.filter(b => {
            const r = b.getBoundingClientRect(), bounds = bar.getBoundingClientRect()
            return r.left < bounds.left - .5 || r.right > bounds.right + .5 ||
              !b.contains(document.elementFromPoint(r.left + r.width/2, r.top + r.height/2))
          }).map(b => b.ariaLabel ?? b.innerText)
          return { missed, scroll: bar.scrollLeft, commands: controls.includes(cmd), x: box.left + box.width/2, y: box.top + box.height/2 }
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
        expect(geometry, `${theme} ×${scale}`).toMatchObject({ missed: [], scroll: 0, commands: true })
        await page.mouse("mousePressed", geometry.x, geometry.y)
        await page.mouse("mouseReleased", geometry.x, geometry.y)
        await until(page, `document.activeElement.id === 'command-palette-input'`, "palette input")
        await page.pressEscape()
        await until(page, `document.activeElement === document.querySelector('${host} [data-key="commands"]')`, "Commands focus return")
      }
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
