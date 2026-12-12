import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4577
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/todo-fixture.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 390, 820)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Todo fixture did not start")
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test("todo panel occupies composer flow and keeps transcript clear on phone, tablet, and desktop", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const width of [390, 820, 1440]) for (const theme of ["light", "dark"] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 820)
      await page.setColorScheme(theme)
      await page.injectOnNewDocument(`localStorage.removeItem('ycoding.remote.todo.expanded')`)
      await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html?theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`!!document.querySelector('.todo-panel__toggle')`); attempt++) await Bun.sleep(50)
      expect(await page.evaluate(`!!document.querySelector('.todo-panel__toggle')`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.todo-panel__toggle').getAttribute('aria-expanded')`)).toBe("false")
      expect(await page.evaluate(`document.querySelector('.todo-panel__progress').textContent.trim()`)).toBe("3/8")
      const alignment = await page.evaluate(`(() => { const label = document.querySelector('.todo-panel__heading').getBoundingClientRect(); const icon = document.querySelector('.todo-panel__chevron svg')?.getBoundingClientRect(); return { icon: !!icon, offset: icon ? Math.abs((label.top + label.bottom)/2 - (icon.top + icon.bottom)/2) : Infinity }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, icon: (decodeBoolean)(record["icon"]), offset: (decodeNumber)(record["offset"]) } })
      expect(alignment.icon).toBe(true)
      expect(alignment.offset).toBeLessThanOrEqual(1)
      await page.setCoarsePointer(true)
      expect(await page.evaluate(`document.querySelector('.todo-panel__toggle').getBoundingClientRect().height`)).toBeGreaterThanOrEqual(44)
      await page.evaluate(`document.querySelector('.todo-panel__toggle').click()`)
      expect(await page.evaluate(`document.querySelector('.todo-panel__toggle').getAttribute('aria-expanded')`)).toBe("true")
      expect(await page.evaluate(`document.querySelectorAll('.todo-panel__item').length`)).toBe(8)
      expect(await page.evaluate(`(() => { const done = document.querySelector('.todo-panel__item--completed'); const active = document.querySelector('.todo-panel__item--in_progress'); const cancelled = document.querySelector('.todo-panel__item--cancelled'); return { completed: done.querySelector('.todo-panel__marker').textContent, active: active.querySelector('.todo-panel__marker').textContent, cancelled: cancelled.querySelector('.todo-panel__marker').textContent, struck: getComputedStyle(cancelled.querySelector('.todo-panel__text')).textDecorationLine.includes('line-through'), contrast: getComputedStyle(done).color !== getComputedStyle(active).color }; })()`)).toEqual({ completed: "✓", active: "●", cancelled: "–", struck: true, contrast: true })
      const bounds = await page.evaluate(`(() => { const t = document.querySelector('[data-testid="transcript"]').getBoundingClientRect(); const p = document.querySelector('.todo-panel').getBoundingClientRect(); const c = document.querySelector('.composer').getBoundingClientRect(); const l = document.querySelector('.todo-panel__list'); return { transcriptBottom: t.bottom, panelTop: p.top, panelBottom: p.bottom, composerTop: c.top, scrollable: l.scrollHeight > l.clientHeight, pageOverflow: document.documentElement.scrollWidth > innerWidth }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transcriptBottom: (decodeNumber)(record["transcriptBottom"]), panelTop: (decodeNumber)(record["panelTop"]), panelBottom: (decodeNumber)(record["panelBottom"]), composerTop: (decodeNumber)(record["composerTop"]), scrollable: (decodeBoolean)(record["scrollable"]), pageOverflow: (decodeBoolean)(record["pageOverflow"]) } })
      expect(bounds.transcriptBottom).toBeLessThanOrEqual(bounds.panelTop)
      expect(bounds.panelBottom).toBeLessThanOrEqual(bounds.composerTop)
      expect(bounds.scrollable).toBe(true)
      expect(bounds.pageOverflow).toBe(false)
      await page.evaluate(`window.updateTodos([{content:'Live work',status:'in_progress',priority:'high'}])`)
      expect(await page.evaluate(`document.querySelector('.todo-panel__item').textContent`)).toContain("Live work")
      expect(await page.evaluate(`document.querySelector('.todo-panel__progress').textContent.trim()`)).toBe("0/1")
      await page.evaluate(`window.updateTodos([{content:'Live work',status:'completed',priority:'high'},{content:'Wrapped up',status:'completed',priority:'low'}])`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.todo-panel') === null`); attempt++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.todo-panel') === null`)).toBe(true)
      await page.evaluate(`window.updateTodos([{content:'Live work',status:'completed',priority:'high'},{content:'Follow-up',status:'pending',priority:'low'}])`)
      expect(await page.evaluate(`document.querySelector('.todo-panel__progress').textContent.trim()`)).toBe("1/2")
      await page.evaluate(`window.updateTodos([])`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.todo-panel') === null`); attempt++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.todo-panel') === null`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("terminal Todo exit keeps its flow slot and focus blocked until one bounded removal", async () => {
  const page = await browser!.openPage()
  try {
    for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) for (const reduced of [false, true]) {
      await page.setViewport(width!, height!)
      await page.setColorScheme(theme)
      await page.setReducedMotion(reduced)
      await page.setAnimationPlaybackRate(reduced ? 1 : 0)
      await page.injectOnNewDocument(`localStorage.removeItem('ycoding.remote.todo.expanded')`)
      await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html?theme=${theme}`)
      expect(await page.evaluate(`matchMedia('(prefers-reduced-motion: reduce)').matches`)).toBe(reduced)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`!!document.querySelector('.todo-panel__toggle')`); attempt++) await Bun.sleep(50)
      await page.evaluate(`document.fonts.ready`)
      await page.evaluate(`document.querySelector('.todo-panel__toggle').click()`)
      await page.evaluate(`(async () => { const animations = document.querySelector('.todo-panel__drawer').getAnimations(); await Promise.all(animations.map(animation => animation.ready)); animations.forEach(animation => animation.finish()); await Promise.all(animations.map(animation => animation.finished)); })()`)
      const exit = await page.evaluate(`(() => {
        const root = document.querySelector('[data-testid="transcript"]'), panel = document.querySelector('.todo-panel'); root.scrollTop = 180;
        const before = { height:panel.getBoundingClientRect().height, bottom:document.querySelector('.composer').getBoundingClientRect().bottom, scroll:root.scrollTop };
        window.todoRemovals = 0; new MutationObserver(() => { if (!panel.isConnected) window.todoRemovals++ }).observe(panel.parentElement, { childList:true });
        window.updateTodos([{content:'Finished',status:'completed',priority:'high'}]);
        const current = document.querySelector('.todo-panel');
        const pending = { present:!!current, inert:current?.inert ?? false, hidden:current?.getAttribute('aria-hidden') === 'true', focusable:!!current?.querySelector('button:not(:disabled)'), height:current?.getBoundingClientRect().height ?? 0, bottom:document.querySelector('.composer').getBoundingClientRect().bottom, scroll:root.scrollTop };
        const animations = current?.getAnimations() ?? [], transitions = animations.map(animation => ({ property:animation.transitionProperty, duration:animation.effect.getTiming().duration }));
        animations.forEach(animation => { animation.pause(); animation.currentTime = 110 });
        const midpoint = current ? { present:current.isConnected, height:current.getBoundingClientRect().height, opacity:Number(getComputedStyle(current).opacity) } : null;
        animations.forEach(animation => animation.play());
        return { before, pending, transitions, midpoint };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, before: ((value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), bottom: (decodeNumber)(record["bottom"]), scroll: (decodeNumber)(record["scroll"]) } })(record["before"]), pending: ((value: unknown) => { const record = decodeRecord(value); return { ...record, present: (decodeBoolean)(record["present"]), inert: (decodeBoolean)(record["inert"]), hidden: (decodeBoolean)(record["hidden"]), focusable: (decodeBoolean)(record["focusable"]), height: (decodeNumber)(record["height"]), bottom: (decodeNumber)(record["bottom"]), scroll: (decodeNumber)(record["scroll"]) } })(record["pending"]), transitions: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, property: (decodeString)(record["property"]), duration: (decodeNumber)(record["duration"]) } }))(record["transitions"]), midpoint: (decodeNullable((value: unknown) => { const record = decodeRecord(value); return { ...record, present: (decodeBoolean)(record["present"]), height: (decodeNumber)(record["height"]), opacity: (decodeNumber)(record["opacity"]) } }))(record["midpoint"]) } })
      await page.setAnimationPlaybackRate(1)
      const before = exit.before
      const pending = exit.pending
      if (reduced) {
        expect(pending.present).toBe(false)
        expect(exit.transitions).toEqual([])
        expect(exit.midpoint).toBeNull()
      }
      else {
        expect(pending.present).toBe(true)
        expect(pending.inert).toBe(true)
        expect(pending.hidden).toBe(true)
        expect(pending.focusable).toBe(false)
        expect(pending.height).toBeGreaterThan(0)
        expect(Math.abs(pending.height - before.height)).toBeLessThanOrEqual(2)
        expect(Math.abs(pending.bottom - before.bottom)).toBeLessThanOrEqual(2)
        expect(Math.abs(pending.scroll - before.scroll)).toBeLessThanOrEqual(2)
        expect(exit.transitions).toEqual([{ property:"max-height", duration:220 }, { property:"opacity", duration:220 }])
        expect(exit.midpoint?.present).toBe(true)
        expect(exit.midpoint?.opacity).toBeGreaterThan(0)
        expect(exit.midpoint?.opacity).toBeLessThan(1)
        const midHeight = exit.midpoint!.height
        expect(midHeight).toBeGreaterThan(0)
        expect(midHeight).toBeLessThan(before.height)
        if (theme === "light" && width === 390) console.info("todo exit geometry", JSON.stringify({ before, pending, midHeight }))
      }
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.todo-panel') === null`); attempt++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.todo-panel') === null`)).toBe(true)
      expect(await page.evaluate(`window.todoRemovals`)).toBe(1)
      expect(await page.evaluate(`Math.abs(document.querySelector('.composer').getBoundingClientRect().bottom - ${before.bottom})`)).toBeLessThanOrEqual(2)
      expect(await page.evaluate(`Math.abs(document.querySelector('[data-testid="transcript"]').scrollTop - ${before.scroll})`)).toBeLessThanOrEqual(2)
    }
  } finally { await page.close() }
}, 30_000)

test("no-todo Session keeps the composer at its original bottom edge", async () => {
  if (!browser) throw new Error("Browser not started")
  for (const width of [390, 820, 1440]) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 820)
      await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html?panel=off`)
      expect(await page.evaluate(`document.querySelector('.todo-panel') === null`)).toBe(true)
      const original = await page.evaluate(`document.querySelector('.composer').getBoundingClientRect().bottom`, decodeNumber)
      await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html`)
      await page.evaluate(`window.updateTodos([])`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.todo-panel') === null`); attempt++) await Bun.sleep(20)
      const empty = await page.evaluate(`(() => { const c = document.querySelector('.composer').getBoundingClientRect(); return { panel: !!document.querySelector('.todo-panel'), composerBottom: c.bottom, composerTop: c.top, transcriptBottom: document.querySelector('[data-testid="transcript"]').getBoundingClientRect().bottom }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, panel: (decodeBoolean)(record["panel"]), composerBottom: (decodeNumber)(record["composerBottom"]), transcriptBottom: (decodeNumber)(record["transcriptBottom"]), composerTop: (decodeNumber)(record["composerTop"]) } })
      expect(empty.panel).toBe(false)
      expect(empty.composerBottom).toBe(original)
      expect(empty.transcriptBottom).toBeLessThanOrEqual(empty.composerTop)
    } finally { await page.close() }
  }
})

test("todo toggle persists per browser and reduced motion disables expansion transitions", async () => {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  try {
    await page.setViewport(1024, 820)
    await page.setReducedMotion(true)
    await page.injectOnNewDocument(`if (!sessionStorage.getItem('todo-persistence-started')) { localStorage.removeItem('ycoding.remote.todo.expanded'); sessionStorage.setItem('todo-persistence-started', 'true') }`)
    await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html?theme=dark`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`!!document.querySelector('.todo-panel__toggle')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.todo-panel__drawer')).transitionDuration`)).toBe("0s, 0.08s")
    await page.evaluate(`document.querySelector('.todo-panel__toggle').click()`)
    expect(await page.evaluate(`localStorage.getItem('ycoding.remote.todo.expanded')`)).toBe("true")
    await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html?theme=dark`)
    expect(await page.evaluate(`document.querySelector('.todo-panel__toggle').getAttribute('aria-expanded')`)).toBe("true")
  } finally { await page.close() }
})
