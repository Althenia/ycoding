import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4399
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore",
  })
  const deadline = Date.now() + 20_000
  while (Date.now() < deadline) {
    if (server.exitCode !== null) throw new Error(`Notifications fixture exited with code ${server.exitCode}`)
    if (await fetch(`http://127.0.0.1:${port}/verify/notifications-fixture.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 390, 844)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Notifications fixture did not start")
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited }, 30_000)

async function open(width: number, theme: "light" | "dark", initial = "seeded", extra = "") {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  await page.setViewport(width, 844)
  await page.injectOnNewDocument(`localStorage.clear()`)
  await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=${theme}&initial=${initial}${extra}`)
  const deadline = Date.now() + 8_000
  while (Date.now() < deadline) {
    if (await page.evaluate(`document.querySelector('.yc-notification-center__trigger') !== null`)) return page
    await Bun.sleep(50)
  }
  await page.close()
  throw new Error("Notification center did not mount")
}

describe("notification center and live toasts", () => {
  for (const [width, theme, coarse, scale] of [[1440, "dark", false, 1], [390, "dark", true, 1], [320, "light", true, 2]] as const) {
    test(`review outcome keeps Retry and dismiss visible at ${width}px`, async () => {
      const page = await open(width, theme, "empty")
      try {
        await page.setViewport(width, 844, 2)
        await page.setCoarsePointer(coarse)
        await page.setReducedMotion(true)
        await page.evaluate(`for (const name of ['--yc-size-xs', '--yc-size-sm']) {
          const root = document.documentElement
          root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
        }`)
        for (const retry of [true, false]) {
          await page.evaluate(`window.remoteReviewFailure(${retry})`)
          await page.evaluate(`document.fonts.ready.then(() => Promise.all(document.querySelector('.mutation-toast').getAnimations().map(a => a.finished))).then(() => true)`)
          expect(await page.evaluate(`Array.from(document.querySelectorAll('.mutation-toast .yc-toast__body > *'), el => el.textContent)`)).toEqual([
            "Review decision · Failed", "Restart recovery cannot be decided in the current task state",
          ])
          if (retry && process.env.YCODING_TOAST_CAPTURE_DIR) {
            await Bun.write(`${process.env.YCODING_TOAST_CAPTURE_DIR}/review-${width}-${theme}@2x.png`, Buffer.from(await page.screenshot(), "base64"))
          }
          expect(await page.evaluate(`(() => {
            const toast = document.querySelector('.mutation-toast'), box = toast.getBoundingClientRect()
            const controls = [...toast.querySelectorAll('button')]
            const close = controls.at(-1).getBoundingClientRect()
            const body = toast.querySelector('.yc-toast__body').getBoundingClientRect()
            const action = toast.querySelector('.yc-toast__open')?.getBoundingClientRect()
            const centered = r => Math.abs(r.y + r.height / 2 - close.y - close.height / 2) < 1
            return {
              frame: box.left >= 0 && box.right <= innerWidth && box.bottom <= innerHeight && box.top >= document.querySelector('header').getBoundingClientRect().bottom && devicePixelRatio === 2 && (innerWidth < 1440 || box.width === 390),
              action: !action || (${scale} === 1 ? centered(action) && action.left >= body.right && action.right <= close.left : action.top >= body.bottom && action.left === body.left),
              names: controls.map(b => b.getAttribute('aria-label')),
              trailing: centered(body) && close.left >= body.right && close.right <= box.right - 4,
              text: [...toast.querySelectorAll('strong, .yc-toast__body span, .yc-toast__open')].every(el => {
                const range = document.createRange()
                range.selectNodeContents(el)
                const r = el.getBoundingClientRect()
                return [...range.getClientRects()].every(line => line.left >= r.left - 1 && line.right <= r.right + 1 && line.top >= box.top && line.bottom <= box.bottom)
              }),
              fits: [...toast.querySelectorAll('strong, .yc-toast__body span, button, svg')].every(el => {
                const r = el.getBoundingClientRect()
                return r.left >= box.left && r.right <= box.right && r.top >= box.top && r.bottom <= box.bottom && el.scrollWidth <= el.clientWidth
              }),
              reachable: controls.every(b => {
                const r = b.getBoundingClientRect()
                return Math.min(r.width, r.height) >= ${coarse ? 44 : 24} && b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
              }),
            }
          })()`)).toEqual({ names: [...(retry ? ["Retry Review decision"] : []), "Dismiss Review decision outcome"], frame: true, action: true, text: true, trailing: true, fits: true, reachable: true })
          await page.evaluate(`document.querySelector('.yc-notification-center__trigger').focus()`)
          await page.pressKey("Tab", "Tab", 9)
          expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__${retry ? "open" : "close"}:focus-visible')`)).toBe(true)
          if (retry) {
            await page.pressKey("Tab", "Tab", 9)
            expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__close:focus-visible')`)).toBe(true)
            await page.pressKey("Tab", "Tab", 9, undefined, 8)
            expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__open:focus-visible')`)).toBe(true)
          }
          await page.pressKey("Enter", "Enter", 13, "\r")
          for (let attempt = 0; attempt < 30 && await page.evaluate(`!!document.querySelector('.mutation-toast')`); attempt++) await Bun.sleep(30)
          expect(await page.evaluate(`document.querySelector('.mutation-toast') === null`)).toBe(true)
          expect(await page.evaluate(`window.remoteOutcomeActions()`)).toEqual({ retries: ["review_fixture"], dismissals: retry ? ["review_fixture"] : ["review_fixture", "review_fixture"] })
        }
        await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
        expect(await page.evaluate(`(() => {
          const toast = document.querySelector('.yc-toast--approval-requested')
          const open = toast.querySelector('.yc-toast__open').getBoundingClientRect()
          const close = toast.querySelector('.yc-toast__close').getBoundingClientRect()
          return open.right <= close.left && close.right <= toast.getBoundingClientRect().right && open.top < close.bottom && close.top < open.bottom
        })()`)).toBe(true)
      } finally { await page.close() }
    }, 15_000)
  }

  test("review outcome stays paused until both hover and focus leave", async () => {
    const page = await open(390, "dark", "empty")
    try {
      await page.evaluate(`window.remoteReviewFailure(true)`)
      const [x, y] = await page.evaluate(`(() => {
        const r = document.querySelector('.mutation-toast').getBoundingClientRect()
        return [r.x + r.width / 2, r.y + r.height / 2]
      })()`, decodeArray(decodeNumber))
      const state = () => page.evaluate(`(() => {
        const toast = document.querySelector('.mutation-toast')
        return [toast.matches(':hover'), toast.matches(':focus-within'), toast.classList.contains('yc-toast--paused')]
      })()`)
      if (x === undefined || y === undefined) throw new Error("Missing review outcome coordinates")
      await page.mouse("mouseMoved", x, y)
      await page.pressKey("Tab", "Tab", 9)
      await page.pressKey("Tab", "Tab", 9)
      expect(await state()).toEqual([true, true, true])
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await state()).toEqual([true, false, true])
      await page.pressKey("Tab", "Tab", 9)
      await page.mouse("mouseMoved", 1, 1)
      expect(await state()).toEqual([false, true, true])
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await state()).toEqual([false, false, false])
    } finally { await page.close() }
  })

  test("review outcome retries once during exit and Close only dismisses", async () => {
    const page = await open(390, "dark", "empty")
    try {
      for (const action of ["open", "close"]) {
        await page.evaluate(`window.remoteReviewFailure(true); document.querySelector('.yc-notification-center__trigger').focus()`)
        await page.pressKey("Tab", "Tab", 9)
        if (action === "close") await page.pressKey("Tab", "Tab", 9)
        expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__${action}:focus-visible')`)).toBe(true)
        await page.pressKey("Enter", "Enter", 13, "\r")
        if (action === "open") {
          await page.pressKey("Enter", "Enter", 13, "\r")
          expect(await page.evaluate(`!!document.querySelector('.mutation-toast.yc-toast--leaving')`)).toBe(true)
        }
        for (let attempt = 0; attempt < 30 && await page.evaluate(`!!document.querySelector('.mutation-toast')`); attempt++) await Bun.sleep(30)
        expect(await page.evaluate(`document.querySelector('.mutation-toast') === null`)).toBe(true)
        expect(await page.evaluate(`window.remoteOutcomeActions()`)).toEqual({ retries: ["review_fixture"], dismissals: action === "open" ? ["review_fixture"] : ["review_fixture", "review_fixture"] })
      }
    } finally { await page.close() }
  })

  test("an unresolved Session title updates its visible row and toast without restarting either", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "empty")
      try {
        expect(await page.evaluate(`document.visibilityState`)).toBe("visible")
        await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha', false)`)
        for (let attempt = 0; attempt < 30 && !await page.evaluate(`document.querySelector('.yc-toast__body span') !== null`); attempt += 1) await Bun.sleep(30)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`({ row: document.querySelector('.yc-notification__open span')?.textContent, toast: document.querySelector('.yc-toast__body span')?.textContent })`)).toEqual({ row: "An action needs attention.", toast: "An action needs attention." })
        await page.evaluate(`window.noticeRow = document.querySelector('.yc-notification'); window.noticeToast = document.querySelector('.yc-toast'); window.remoteResolveTitle('ses_alpha', 'Alpha Session')`)
        expect(await page.evaluate(`({ row: document.querySelector('.yc-notification__open span')?.textContent, toast: document.querySelector('.yc-toast__body span')?.textContent, sameRow: document.querySelector('.yc-notification') === window.noticeRow, sameToast: document.querySelector('.yc-toast') === window.noticeToast })`)).toEqual({ row: "Alpha Session", toast: "Alpha Session", sameRow: true, sameToast: true })
        await page.pressEscape()
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification__open span')?.textContent ?? ''`)).toBe("Alpha Session")
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-toast__body span')?.textContent ?? ''`)).toBe("Alpha Session")
      } finally { await page.close() }
    }
  }, 15_000)

  test("live status, clock, read, and reconnect updates preserve an open center and its settled rows", async () => {
    for (const [width, height] of [[390, 844], [1440, 900]] as const) for (const theme of ["light", "dark"] as const) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.injectOnNewDocument(`(() => {
          const now = Date.now.bind(Date); let offset = 0;
          const interval = window.setInterval.bind(window); const minutes = [];
          Date.now = () => now() + offset;
          window.setInterval = (callback, delay, ...args) => {
            if (delay === 60000 && typeof callback === 'function') minutes.push(() => callback(...args));
            return interval(callback, delay, ...args);
          };
          window.advanceNoticeMinutes = (count) => { offset += count * 60000; minutes.forEach(tick => tick()); };
          localStorage.clear();
        })()`)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`(window.remoteOperationReport?.().operations['session.status'] ?? 0) > 0 && document.querySelector('.yc-notification-center__trigger') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`window.remoteStatus(['ses_fixture','ses_a','ses_b','ses_c'], []); window.remoteStatus(['ses_a','ses_b','ses_c'], []); window.advanceNoticeMinutes(2); window.remoteStatus(['ses_b','ses_c'], []); window.advanceNoticeMinutes(2); window.remoteStatus(['ses_c'], []); window.advanceNoticeMinutes(1); window.remoteStatus([], []); window.advanceNoticeMinutes(3)`)
        expect(await page.evaluate(`Number(document.querySelector('.yc-notification-center__badge')?.textContent)`)).toBe(7)
        await page.evaluate(`(() => {
          window.addedNoticeRows = new Set(); window.removedNoticeRows = new Set();
          new MutationObserver(records => records.forEach(record => {
            for (const node of record.addedNodes) if (node instanceof Element) {
              if (node.matches('.yc-notification')) window.addedNoticeRows.add(node);
              node.querySelectorAll('.yc-notification').forEach(row => window.addedNoticeRows.add(row));
            }
            for (const node of record.removedNodes) if (node instanceof Element) {
              if (node.matches('.yc-notification')) window.removedNoticeRows.add(node);
              node.querySelectorAll('.yc-notification').forEach(row => window.removedNoticeRows.add(row));
            }
          })).observe(document.querySelector('.yc-notification-center'), { childList: true, subtree: true });
          document.querySelector('.yc-notification-center__trigger').click();
        })()`)
        await page.evaluate(`Promise.allSettled([...document.querySelectorAll('.yc-notification-panel, .yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        await Bun.sleep(300)
        const initial = await page.evaluate(`(() => {
          window.noticePanel = document.querySelector('.yc-notification-panel');
          window.noticeRows = [...document.querySelectorAll('.yc-notification')];
          return { added: window.addedNoticeRows.size, removed: window.removedNoticeRows.size, ages: [...document.querySelectorAll('.yc-notification time')].map(node => node.textContent), label: document.querySelector('.yc-notification-panel__new')?.textContent ?? '', unread: document.querySelectorAll('.yc-notification__unread:not([aria-hidden="true"])').length };
        })()`)
        const sample = `(() => {
          const panel = document.querySelector('.yc-notification-panel'), rows = [...document.querySelectorAll('.yc-notification')], rect = panel.getBoundingClientRect();
          return { retained: window.noticeRows.every(node => rows.includes(node)), panelSame: panel === window.noticePanel,
            activeRows: rows.filter(node => node.getAnimations().some(animation => animation.playState === 'running')).length,
            age: rows.map(node => node.querySelector('time')?.textContent), badge: document.querySelector('.yc-notification-center__badge')?.textContent ?? '',
            label: document.querySelector('.yc-notification-panel__new')?.textContent ?? '', rect: [rect.left, rect.top, rect.width, rect.height],
            added: window.addedNoticeRows.size, removed: window.removedNoticeRows.size };
        })()`
        const before = await page.evaluate(sample, (value: unknown) => { const record = decodeRecord(value); return { ...record, rect: (decodeArray(decodeNumber))(record["rect"]), badge: (decodeString)(record["badge"]) } })
        await page.evaluate(`window.remoteStatus([], [])`)
        const status = await page.evaluate(sample, (value: unknown) => { const record = decodeRecord(value); return { ...record, retained: (decodeBoolean)(record["retained"]), panelSame: (decodeBoolean)(record["panelSame"]), activeRows: (decodeNumber)(record["activeRows"]), rect: (decodeArray(decodeNumber))(record["rect"]), added: (decodeNumber)(record["added"]), removed: (decodeNumber)(record["removed"]) } })
        await page.evaluate(`window.advanceNoticeMinutes(1)`)
        const tick = await page.evaluate(sample, (value: unknown) => { const record = decodeRecord(value); return { ...record, retained: (decodeBoolean)(record["retained"]), panelSame: (decodeBoolean)(record["panelSame"]), activeRows: (decodeNumber)(record["activeRows"]), age: (decodeArray(decodeString))(record["age"]), rect: (decodeArray(decodeNumber))(record["rect"]), added: (decodeNumber)(record["added"]), removed: (decodeNumber)(record["removed"]) } })
        await page.evaluate(`window.remoteStatus(['ses_new'], []); window.remoteStatus([], [])`)
        await page.evaluate(`Promise.allSettled([...document.querySelectorAll('.yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        const newNotice = await page.evaluate(sample, (value: unknown) => { const record = decodeRecord(value); return { ...record, retained: (decodeBoolean)(record["retained"]), panelSame: (decodeBoolean)(record["panelSame"]), activeRows: (decodeNumber)(record["activeRows"]), rect: (decodeArray(decodeNumber))(record["rect"]), badge: (decodeString)(record["badge"]), added: (decodeNumber)(record["added"]), removed: (decodeNumber)(record["removed"]) } })
        const snapshotReads = await page.evaluate(`window.remoteOperationReport().operations['session.snapshot'] ?? 0`, decodeNumber)
        await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button => button.textContent?.includes('Simulate disconnect and reconnect')).click()`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.remote-connection-label')?.textContent?.trim() === 'Connected' && document.querySelector('.status-strip') === null`); attempt += 1) await Bun.sleep(50)
        const reconnect = await page.evaluate(sample, (value: unknown) => { const record = decodeRecord(value); return { ...record, retained: (decodeBoolean)(record["retained"]), panelSame: (decodeBoolean)(record["panelSame"]), activeRows: (decodeNumber)(record["activeRows"]), rect: (decodeArray(decodeNumber))(record["rect"]), added: (decodeNumber)(record["added"]), removed: (decodeNumber)(record["removed"]) } })
        expect(initial).toEqual({ added: 7, removed: 0, ages: ["3m", "4m", "6m", "8m", "8m", "8m", "8m"], label: "7 new", unread: 7 })
        for (const update of [status, tick, newNotice, reconnect]) {
          expect(update.retained).toBe(true)
          expect(update.panelSame).toBe(true)
          expect(update.activeRows).toBe(0)
        }
        expect(status.rect).toEqual(before.rect)
        expect(tick.rect).toEqual(before.rect)
        expect(before.badge).toBe("7")
        expect(newNotice.badge).toBe("8")
        expect(reconnect.rect).toEqual(newNotice.rect)
        expect(reconnect.added).toBe(8)
        expect(reconnect.removed).toBe(0)
        expect(await page.evaluate(`window.remoteOperationReport().operations['session.snapshot'] ?? 0`)).toBeGreaterThan(snapshotReads)
        expect(tick.age).toEqual(["4m", "5m", "7m", "9m", "9m", "9m", "9m"])
      } finally { await page.close() }
    }
  }, 60_000)

  test("attributes a browser relay reconnect in the connection status without a machine-disconnected notice", async () => {
    if (!browser) throw new Error("Browser not started")
    const page = await browser.openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.remote-connection-label')?.textContent?.trim() === 'Connected'`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.status-strip') === null`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button => button.textContent?.includes('Simulate disconnect and reconnect'))?.click()`)
      expect(await page.evaluate(`document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? ''`)).toBe("Connecting — Opening the relay connection. · Last browser relay drop (1006): synthetic disconnect")
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.remote-connection-label')?.textContent?.trim() === 'Connected' && document.querySelector('.status-strip') === null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger')?.click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification--machine-offline').length`)).toBe(0)
    } finally { await page.close() }
  }, 15_000)

  test("renders a bounded panel in light and dark desktop and phone layouts with keyboard and item actions", async () => {
    for (const width of [390, 1440]) for (const theme of ["light", "dark"] as const) {
      const page = await open(width, theme)
      try {
        expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
        expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-label')`)).toContain("2 unread")
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const result = await page.evaluate(`(() => {
          const panel = document.querySelector('.yc-notification-panel'); const rect = panel.getBoundingClientRect();
          const item = panel.querySelector('.yc-notification');
          return { count: panel.querySelectorAll('.yc-notification').length, today: panel.textContent.includes('Today'), newLabel: panel.querySelector('.yc-notification-panel__new')?.textContent ?? '', unread: panel.querySelectorAll('.yc-notification__unread:not([aria-hidden="true"])').length, overflow: document.documentElement.scrollWidth > innerWidth, left: rect.left, right: rect.right, radius: getComputedStyle(panel).borderTopLeftRadius, motion: getComputedStyle(panel).animationName, theme: document.documentElement.dataset.theme, bodyWidth: item.querySelector('.yc-notification__open').getBoundingClientRect().width, tonesMatch: [...panel.querySelectorAll('.yc-notification')].every(row => getComputedStyle(row.querySelector('strong')).color === getComputedStyle(row.querySelector('.yc-notification__icon')).color) };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, count: (decodeNumber)(record["count"]), today: (decodeBoolean)(record["today"]), newLabel: (decodeString)(record["newLabel"]), unread: (decodeNumber)(record["unread"]), overflow: (decodeBoolean)(record["overflow"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), radius: (decodeString)(record["radius"]), motion: (decodeString)(record["motion"]), theme: (decodeString)(record["theme"]), bodyWidth: (decodeNumber)(record["bodyWidth"]), tonesMatch: (decodeBoolean)(record["tonesMatch"]) } })
        expect(result).toMatchObject({ count: 2, today: true, newLabel: "2 new", unread: 2, overflow: false, radius: "8px", theme, tonesMatch: true })
        expect(result.left).toBeGreaterThanOrEqual(0)
        expect(result.right).toBeLessThanOrEqual(width)
        expect(result.motion).not.toBe("none")
        expect(result.bodyWidth).toBeGreaterThan(140)
        await page.evaluate(`Promise.all([...document.querySelectorAll('.yc-notification-panel, .yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        await Bun.write(new URL(`../../../.cache/tmp/notifications-${width}-${theme}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').focus(); document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(1)
        await page.evaluate(`document.querySelector('.yc-notification__open').click()`)
        expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
        expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'false' && document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        await page.evaluate(`document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))`)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? ''`)).toBe("You're all caught up")
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement === document.querySelector('.yc-notification-center__trigger') && document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("opening the center keeps every notice until the Read all icon or a deliberate dismiss removes it", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme)
      try {
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const opened = await page.evaluate(`(() => {
          const action = document.querySelector('.yc-notification-panel__action');
          return { rows: document.querySelectorAll('.yc-notification').length, badge: document.querySelector('.yc-notification-center__badge')?.textContent ?? '',
            actions: document.querySelectorAll('.yc-notification-panel__action').length, label: action?.getAttribute('aria-label') ?? '', icon: action?.querySelector('svg') !== null };
        })()`)
        expect(opened).toEqual({ rows: 2, badge: "2", actions: 1, label: "Read all", icon: true })
        await page.evaluate(`document.querySelector('.yc-notification-panel__action').click()`)
        expect(await page.evaluate(`({ rows: document.querySelectorAll('.yc-notification').length, badge: document.querySelector('.yc-notification-center__badge') !== null, empty: document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? '' })`))
          .toEqual({ rows: 1, badge: false, empty: "" })
        expect(await page.evaluate(`document.querySelector('.yc-notification').dataset.read`)).toBe("true")
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? ''`)).toBe("You're all caught up")
      } finally { await page.close() }
    }
  }, 15_000)

  test("finished work, machine status, and relay-synced attention stay in the center without a popup; a guardrail block raised here pops one", async () => {
    const page = await open(390, "light", "empty")
    try {
      await page.evaluate(`window.remoteNotify('agent-completed', 'ses_alpha'); window.remoteNotify('machine-offline', 'ses_alpha'); window.remoteNotify('approval-requested', 'ses_beta', true, true)`)
      await Bun.sleep(300)
      expect(await page.evaluate(`({ toasts: document.querySelectorAll('.yc-toast').length, badge: document.querySelector('.yc-notification-center__badge')?.textContent ?? '' })`)).toEqual({ toasts: 0, badge: "3" })
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 1; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`[...document.querySelectorAll('.yc-toast')].map(toast => toast.className.includes('yc-toast--approval-requested') ? 'attention' : 'other')`)).toEqual(["attention"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(4)
    } finally { await page.close() }
  }, 15_000)

  test("opening a live notice from its toast reads that notice rather than only closing the toast", async () => {
    const page = await open(390, "light", "empty")
    try {
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(1)
      await page.evaluate(`document.querySelector('.yc-toast__open').click()`)
      expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(0)
    } finally { await page.close() }
  }, 15_000)

  test("a relay sync error is announced on the bell and in the panel with a Retry action", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "seeded", "&sync=error")
      try {
        const bell = await page.evaluate(`({ label: document.querySelector('.yc-notification-center__trigger').getAttribute('aria-label'), badge: document.querySelector('.yc-notification-center__badge--error')?.textContent ?? '' })`)
        expect(bell).toEqual({ label: "Notifications, 2 unread, sync unavailable", badge: "!" })
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const panel = await page.evaluate(`(() => {
          const error = document.querySelector('.yc-notification-panel__error');
          return { role: error?.getAttribute('role') ?? null, text: error?.querySelector('span')?.textContent ?? '', retry: error?.querySelector('button')?.textContent ?? '', overflow: document.documentElement.scrollWidth > innerWidth };
        })()`)
        expect(panel).toEqual({ role: "alert", text: "Some notifications could not be saved. Stored unread notifications remain available.", retry: "Retry", overflow: false })
      } finally { await page.close() }
    }
  }, 15_000)

  test("notification center enters and exits over frames, then releases its inert closing layer", async () => {
    for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"] as const) for (const reduce of [false, true]) {
      const page = await open(width!, theme)
      try {
        await page.setViewport(width!, height!)
        await page.setReducedMotion(reduce)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const entering = await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => { const panel = document.querySelector('.yc-notification-panel'), style = getComputedStyle(panel); resolve({ duration: parseFloat(style.animationDuration) * 1000, opacity: Number(style.opacity), transform: style.transform }); })))`, (value: unknown) => { const record = decodeRecord(value); return { ...record, duration: (decodeNumber)(record["duration"]), opacity: (decodeNumber)(record["opacity"]), transform: (decodeString)(record["transform"]) } })
        if (reduce) expect(entering).toEqual({ duration: 0, opacity: 1, transform: "none" })
        else {
          expect(entering.duration).toBe(220)
          expect(entering.opacity).toBeGreaterThan(0)
          expect(entering.opacity).toBeLessThan(1)
          expect(entering.transform).not.toBe("none")
        }
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        await page.evaluate(`document.querySelector('.yc-notification-panel__close').focus()`)
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement === document.querySelector('.yc-notification-center__trigger') && document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'false'`)).toBe(true)
        const closing = await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => { const panel = document.querySelector('.yc-notification-panel'), style = panel && getComputedStyle(panel); resolve({ expanded: document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded'), inert: panel?.inert ?? false, focused: document.activeElement === document.querySelector('.yc-notification-center__trigger'), duration: style ? parseFloat(style.animationDuration) * 1000 : 0, opacity: style ? Number(style.opacity) : 0, transform: style?.transform ?? 'none', tabbable: !!panel?.querySelector('button:not([tabindex="-1"])') && !panel.inert }); })))`, (value: unknown) => { const record = decodeRecord(value); return { ...record, expanded: (decodeString)(record["expanded"]), inert: (decodeBoolean)(record["inert"]), focused: (decodeBoolean)(record["focused"]), duration: (decodeNumber)(record["duration"]), opacity: (decodeNumber)(record["opacity"]), transform: (decodeString)(record["transform"]), tabbable: (decodeBoolean)(record["tabbable"]) } })
        expect(closing.expanded).toBe("false")
        expect(closing.focused).toBe(true)
        if (reduce) expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        else {
          expect(closing.inert).toBe(true)
          expect(closing.tabbable).toBe(false)
          expect(closing.duration).toBe(220)
          expect(closing.opacity).toBeLessThan(1)
          expect(closing.transform).not.toBe("none")
          await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
          expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        }
      } finally { await page.close() }
    }
  }, 30_000)

  test("a notification panel reopened during exit remains interactive", async () => {
    const page = await open(390, "light")
    try {
      await page.setReducedMotion(false)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'true' && document.querySelector('.yc-notification-panel')?.inert === false`)).toBe(true)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel') !== null && document.querySelector('.yc-notification-panel')?.inert === false`)).toBe(true)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); document.querySelector('.yc-notification-center__trigger').click()`)
      await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
      await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
    } finally { await page.close() }
  })

  test("shows only new live notices as bounded polite toasts, pauses progress, and keeps center history on dismiss", async () => {
    const page = await open(390, "dark", "empty")
    try {
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 1; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`document.querySelector('.yc-toasts').getAttribute('role')`)).toBe("status")
      expect(await page.evaluate(`document.querySelector('.yc-toast').getBoundingClientRect().top >= document.querySelector('header').getBoundingClientRect().bottom`)).toBe(true)
      await page.evaluate(`document.querySelector('.yc-toast').dispatchEvent(new MouseEvent('mouseenter'))`)
      expect(await page.evaluate(`document.querySelector('.yc-toast').classList.contains('yc-toast--paused')`)).toBe(true)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.yc-toast__progress')).animationPlayState`)).toBe("paused")
      await page.evaluate(`document.querySelector('.yc-toast').dispatchEvent(new MouseEvent('mouseleave'))`)
      await page.evaluate(`document.querySelector('.yc-toast__open').focus()`)
      expect(await page.evaluate(`document.querySelector('.yc-toast').classList.contains('yc-toast--paused')`)).toBe(true)
      await Bun.sleep(260)
      await Bun.write(new URL("../../../.cache/tmp/notifications-toast-390-dark.png", import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      await page.evaluate(`document.querySelector('.yc-toast__open').click()`)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
      expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); ['ses_alpha','ses_beta','ses_alpha','ses_beta'].forEach(id => window.remoteNotify('approval-requested', id))`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 3; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(3)
      await page.evaluate(`document.querySelector('.yc-toast__close').click()`)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(2)
      expect(await page.evaluate(`document.documentElement.scrollWidth - innerWidth`)).toBeLessThanOrEqual(0)
      await Bun.sleep(6_300)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(4)
    } finally { await page.close() }
  }, 15_000)

  test("exposes a 44px dismiss target without hover on a coarse pointer", async () => {
    const page = await open(390, "light")
    try {
      await page.setCoarsePointer(true)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
      const result = await page.evaluate(`(() => { const button = document.querySelector('.yc-notification__dismiss'); const style = getComputedStyle(button); return { size: button.getBoundingClientRect().width, visible: style.opacity === '1', overflow: document.documentElement.scrollWidth > innerWidth }; })()`)
      expect(result).toEqual({ size: 44, visible: true, overflow: false })
    } finally { await page.close() }
  })

  test("re-registers this device's push subscription with the relay when the workspace loads", async () => {
    if (!browser) throw new Error("Browser not started")
    const page = await browser.openPage()
    try {
      await page.injectOnNewDocument(`(() => {
        window.__pushCalls = [];
        Object.defineProperty(Notification, 'permission', { configurable: true, get: () => 'granted' });
        const key = new Uint8Array(65); key[0] = 4;
        const subscription = { endpoint: 'https://fcm.googleapis.com/send/existing', options: { applicationServerKey: key.buffer },
          getKey: (name) => new Uint8Array(name === 'p256dh' ? 65 : 16).buffer, unsubscribe: async () => true };
        const registration = { pushManager: { getSubscription: async () => subscription, subscribe: async () => subscription } };
        Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) });
        const network = window.fetch.bind(window);
        window.fetch = async (input, init) => {
          const url = new URL(typeof input === 'string' ? input : input.url, location.href);
          if (url.pathname === '/api/push/key') return Response.json({ publicKey: 'BA' + 'A'.repeat(85) });
          if (url.pathname === '/api/push/subscriptions') {
            window.__pushCalls.push({ method: init && init.method, body: init && init.body ? JSON.parse(init.body) : undefined });
            return Response.json({ subscribed: true });
          }
          return network(input, init);
        };
      })()`)
      await page.setViewport(1440, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=dark`)
      for (let attempt = 0; attempt < 60 && await page.evaluate(`window.__pushCalls.length`) === 0; attempt += 1) await Bun.sleep(50)
      const calls = await page.evaluate(`window.__pushCalls`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, method: (decodeString)(record["method"]), body: ((value: unknown) => { const record = decodeRecord(value); return { ...record, endpoint: (decodeString)(record["endpoint"]) } })(record["body"]) } }))
      expect(calls).toHaveLength(1)
      expect(calls[0]).toMatchObject({ method: "POST", body: { endpoint: "https://fcm.googleapis.com/send/existing" } })
    } finally { await page.close() }
  })

  test("offers System alerts in the panel while permission is undecided, requests it on click, then confirms and stops offering", async () => {
    if (!browser) throw new Error("Browser not started")
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await browser.openPage()
      try {
        await page.injectOnNewDocument(`(() => {
          window.__pushCalls = []; window.__permissionRequests = 0;
          let permission = 'default';
          Object.defineProperty(Notification, 'permission', { configurable: true, get: () => permission });
          Notification.requestPermission = async () => { window.__permissionRequests += 1; permission = 'granted'; return permission; };
          const key = new Uint8Array(65); key[0] = 4;
          let subscription = null;
          const created = { endpoint: 'https://fcm.googleapis.com/send/new', options: { applicationServerKey: key.buffer },
            getKey: (name) => new Uint8Array(name === 'p256dh' ? 65 : 16).buffer, unsubscribe: async () => true };
          const registration = { pushManager: { getSubscription: async () => subscription, subscribe: async () => (subscription = created) } };
          Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) });
          const network = window.fetch.bind(window);
          window.fetch = async (input, init) => {
            const url = new URL(typeof input === 'string' ? input : input.url, location.href);
            if (url.pathname === '/api/push/key') return Response.json({ publicKey: 'BA' + 'A'.repeat(85) });
            if (url.pathname === '/api/push/subscriptions') {
              window.__pushCalls.push({ method: init && init.method, body: init && init.body ? JSON.parse(init.body) : undefined });
              return Response.json({ subscribed: true });
            }
            return network(input, init);
          };
        })()`)
        await page.setViewport(width, 844)
        await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=${theme}`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-center__trigger') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(() => {
          const strip = document.querySelector('.yc-notification-panel__alerts'); const panel = document.querySelector('.yc-notification-panel');
          return { text: strip.querySelector('[role=status]').textContent, button: strip.querySelector('button').textContent, live: strip.querySelector('[role=status]').getAttribute('aria-live'),
            requests: window.__permissionRequests, fits: strip.scrollWidth <= panel.clientWidth && strip.getBoundingClientRect().right <= panel.getBoundingClientRect().right + 1 }
        })()`)).toEqual({ text: "System alerts are off. Turn them on to hear about finished work and approvals when YCoding is closed.", button: "Turn on System alerts", live: "polite", requests: 0, fits: true })
        await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button').click()`)
        for (let attempt = 0; attempt < 60 && await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`({ text: document.querySelector('.yc-notification-panel__alerts [role=status]').textContent, requests: window.__permissionRequests, calls: window.__pushCalls.length, endpoint: window.__pushCalls[0].body.endpoint })`))
          .toEqual({ text: "System alerts are on for this device.", requests: 1, calls: 1, endpoint: "https://fcm.googleapis.com/send/new" })
      } finally { await page.close() }
    }
  }, 15_000)

  test("a blocked panel recovers on return without a second permission prompt or registration", async () => {
    if (!browser) throw new Error("Browser not started")
    const page = await browser.openPage()
    try {
      await page.injectOnNewDocument(`(() => {
        window.permission = 'denied'; window.prompts = 0; window.alertRequests = []
        Object.defineProperty(Notification, 'permission', { configurable: true, get: () => window.permission })
        Notification.requestPermission = async () => { window.prompts++; return window.permission }
        const registration = { pushManager: { getSubscription: async () => null } }
        Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) })
        const network = window.fetch.bind(window)
        window.fetch = async (input, init) => {
          const url = new URL(typeof input === 'string' ? input : input.url, location.href)
          if (!url.pathname.startsWith('/api/push/')) return network(input, init)
          window.alertRequests.push([init?.method ?? 'GET',url.pathname])
          if (url.pathname === '/api/push/key' && !url.search) return Response.json({ publicKey: 'BA' + 'A'.repeat(85) })
          throw new Error('Unexpected registration')
        }
      })()`)
      await page.setViewport(1440, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=light`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-center__trigger') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`({ text: document.querySelector('.yc-notification-panel__alerts').textContent, buttons: document.querySelectorAll('.yc-notification-panel__alerts button').length })`))
        .toEqual({ text: "System alerts are blocked. Allow notifications for this site in your browser settings.", buttons: 0 })
      await page.evaluate(`window.permission = 'granted'; window.dispatchEvent(new Event('focus')); window.dispatchEvent(new Event('focus'))`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`); attempt++) await Bun.sleep(50)
      expect(await page.evaluate(`({ action: document.querySelector('.yc-notification-panel__alerts button')?.textContent, requests: window.alertRequests, prompts: window.prompts })`))
        .toEqual({ action: "Re-enable", requests: [["GET", "/api/push/key"]], prompts: 0 })
    } finally { await page.close() }
  })

  test("aligns notification rows with the panel heading and its trailing actions", async () => {
    for (const width of [390, 1440]) {
      const page = await open(width, "dark")
      try {
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        await page.evaluate(`Promise.all([...document.querySelectorAll('.yc-notification-panel, .yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        const measure = `(() => {
          const panel = document.querySelector('.yc-notification-panel');
          const head = panel.querySelector('.yc-notification-panel__head');
          const headStyle = getComputedStyle(head);
          const contentLeft = head.getBoundingClientRect().left + parseFloat(headStyle.paddingLeft);
          const contentRight = head.getBoundingClientRect().right - parseFloat(headStyle.paddingRight);
          const label = panel.querySelector('.yc-notification-group h3');
          const labelLeft = label.getBoundingClientRect().left + parseFloat(getComputedStyle(label).paddingLeft);
          const scroll = panel.querySelector('.yc-notification-panel__scroll').getBoundingClientRect();
          const rows = [...panel.querySelectorAll('.yc-notification')].map(row => ({
            rowLeft: row.getBoundingClientRect().left, rowRight: row.getBoundingClientRect().right,
            icon: row.querySelector('.yc-notification__icon').getBoundingClientRect().left,
            time: row.querySelector('time').getBoundingClientRect().right,
          }));
          const dismiss = panel.querySelector('.yc-notification__dismiss');
          return { contentLeft, contentRight, labelLeft, scrollLeft: scroll.left, scrollRight: scroll.right, rows,
            dismissRight: dismiss.getBoundingClientRect().right, dismissVisible: getComputedStyle(dismiss).opacity === '1',
            timeVisible: getComputedStyle(panel.querySelector('.yc-notification time')).visibility === 'visible' };
        })()`
        const resting = await page.evaluate(measure, (value: unknown) => { const record = decodeRecord(value); return { ...record, contentLeft: (decodeNumber)(record["contentLeft"]), contentRight: (decodeNumber)(record["contentRight"]), labelLeft: (decodeNumber)(record["labelLeft"]), scrollLeft: (decodeNumber)(record["scrollLeft"]), scrollRight: (decodeNumber)(record["scrollRight"]), rows: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, rowLeft: (decodeNumber)(record["rowLeft"]), rowRight: (decodeNumber)(record["rowRight"]), icon: (decodeNumber)(record["icon"]), time: (decodeNumber)(record["time"]) } }))(record["rows"]), timeVisible: (decodeBoolean)(record["timeVisible"]) } })
        expect(resting.rows.length, `${width}`).toBe(2)
        expect(Math.abs(resting.labelLeft - resting.contentLeft), `${width} label`).toBeLessThanOrEqual(1)
        for (const row of resting.rows) {
          expect(Math.abs(row.icon - resting.contentLeft), `${width} icon`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.time - resting.contentRight), `${width} time`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.rowLeft - resting.scrollLeft), `${width} divider start`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.rowRight - resting.scrollRight), `${width} divider end`).toBeLessThanOrEqual(1)
        }
        expect(resting.timeVisible).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').focus()`)
        const focused = await page.evaluate(measure, (value: unknown) => { const record = decodeRecord(value); return { ...record, contentRight: (decodeNumber)(record["contentRight"]), dismissRight: (decodeNumber)(record["dismissRight"]), dismissVisible: (decodeBoolean)(record["dismissVisible"]), timeVisible: (decodeBoolean)(record["timeVisible"]) } })
        expect(focused.dismissVisible, `${width} dismiss`).toBe(true)
        expect(focused.timeVisible, `${width} time hidden behind dismiss`).toBe(false)
        expect(Math.abs(focused.dismissRight - focused.contentRight), `${width} dismiss edge`).toBeLessThanOrEqual(1)
      } finally { await page.close() }
    }
  }, 30_000)

  test("a live quota row reuses the center row without a toast, opens Usage for its machine, and leaves on dismiss", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "empty")
      try {
        await page.evaluate(`window.remoteNotifyQuota('will-run-out', 'dev_laptop'); window.remoteNotifyQuota('almost-out', 'dev_studio')`)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => resolve(true)))`)
        expect(await page.evaluate(`document.querySelector('.yc-toast') !== null`)).toBe(false)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`[...document.querySelectorAll('.yc-notification--quota-pace')].map(row => ({
          label: row.querySelector('.yc-notification__open strong').textContent, body: row.querySelector('.yc-notification__open span').textContent,
          enabled: !row.querySelector('.yc-notification__open').disabled, time: row.querySelector('time').textContent }))`)).toEqual([
          { label: "Quota pace", body: "A provider quota is almost out. Open Usage to review.", enabled: true, time: "now" },
          { label: "Quota pace", body: "A provider quota will run out before it resets. Open Usage to review.", enabled: true, time: "now" },
        ])
        await page.evaluate(`document.querySelectorAll('.yc-notification--quota-pace .yc-notification__open')[1].click()`)
        expect(await page.evaluate(`({ usage: window.remoteOpenedUsage(), sessions: window.remoteOpened() })`)).toEqual({ usage: ["dev_laptop"], sessions: [] })
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelectorAll('.yc-notification--quota-pace').length`)).toBe(1)
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`({ rows: document.querySelectorAll('.yc-notification').length, usage: window.remoteOpenedUsage() })`)).toEqual({ rows: 0, usage: ["dev_laptop"] })
      } finally { await page.close() }
    }
  }, 30_000)
})

test("an open group keeps its focused notice while counts, title and membership change", async () => {
  const page = await open(390, "light", "empty")
  try {
    const result = await page.evaluate(`(() => {
      const add = () => remoteNotify('approval-requested', 'ses_alpha', false, true)
      add(); add()
      document.querySelector('.yc-notification-center__trigger').click()
      const group = document.querySelector('[data-session-group="ses_alpha"]')
      const row = group.querySelector('.yc-notification__open')
      row.focus()
      add()
      remoteResolveTitle('ses_alpha', 'Release')
      const title = group.querySelector('.yc-notification-session-head span').textContent
      const retained = document.activeElement === row
      const count = group.querySelectorAll('.yc-notification').length
      row.click()
      return {title, retained, count, opened: remoteOpened()}
    })()`)
    expect(result).toEqual({ title: "Release", retained: true, count: 3, opened: ["ses_alpha"] })
  } finally { await page.close() }
}, 30_000)

test("opening one of two grouped approval alerts keeps both listed, one read, until it is dismissed", async () => {
  const page = await open(1440, "light", "empty")
  try {
    const rows = `[...document.querySelectorAll('.yc-notification')].map(row => row.dataset.read).sort().join()`
    const badge = `document.querySelector('.yc-notification-center__badge')?.textContent ?? ''`
    const openPanel = `document.querySelector('.yc-notification-center__trigger').click()`
    await page.evaluate(`remoteNotify('approval-requested', 'ses_alpha', true, true); remoteNotify('approval-requested', 'ses_alpha', true, true); ${openPanel}`)
    await page.evaluate(`document.querySelector('.yc-notification__open').click()`)
    await page.evaluate(openPanel)
    expect(await page.evaluate(rows)).toBe("false,true")
    expect(await page.evaluate(badge)).toBe("1")
    await page.evaluate(`document.querySelector('.yc-notification[data-read="true"] .yc-notification__dismiss').click()`)
    expect(await page.evaluate(rows)).toBe("false")
    await page.evaluate(`document.querySelector('.yc-notification-panel__action[aria-label="Read all"]').click()`)
    expect(await page.evaluate(rows)).toBe("true")
    expect(await page.evaluate(badge)).toBe("")
  } finally { await page.close() }
}, 30_000)

test("a relay approval alert is marked Resolved once its Session no longer waits for an answer", async () => {
  const page = await open(1440, "light", "empty")
  try {
    const state = `(() => { const row = document.querySelector('.yc-notification'); return [row.dataset.resolved ?? 'open', row.querySelector('.yc-notification__status')?.textContent ?? ''].join() })()`
    await page.evaluate(`remoteNotify('approval-requested', 'ses_alpha', true, true); document.querySelector('.yc-notification-center__trigger').click()`)
    expect(await page.evaluate(state)).toBe("open,")
    await page.evaluate(`remoteWaiting(['ses_alpha'])`)
    expect(await page.evaluate(state)).toBe("open,")
    await page.evaluate(`remoteWaiting([])`)
    expect(await page.evaluate(state)).toBe("true,Resolved")
  } finally { await page.close() }
}, 30_000)
