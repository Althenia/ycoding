import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { startRelayDouble } from "../test/relay-double"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeOptional, decodeRecord, decodeString } from "./cdp"
import { chooseWorkspace, OPEN_SESSIONS_MORE } from "./workspace-controls"

const port = 4197
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 2048, 1366)
  const warm = await browser.openPage()
  try {
    await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/machine`)
    let warmed = false
    for (let attempt = 0; attempt < 300; attempt += 1) {
      warmed = await warm.evaluate(
        "Boolean(document.querySelector('.app--settings .route-panel:not([inert]) .settings')) && document.body.innerText.includes('Keep machine awake')",
        decodeBoolean,
      ).catch(() => false)
      if (warmed) break
      await Bun.sleep(100)
    }
    if (!warmed) throw new Error("Timed out warming up the remote fixture server")
  } finally {
    await warm.close()
  }
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

describe("remote shell layout", () => {
  test("Settings uses one balanced measure for machine, preference, and account rows", async () => {
    const page = await fixture("view=settings#settings/machine", 1440, "Keep machine awake", "dark", 900)
    try {
      await openSettingsMore(page, "More")
      const measure = (selectors: string[]) => page.evaluate(`(() => {
        const settings = document.querySelector('.app--settings .route-panel:not([inert]) .settings'), pane = settings.closest('.preferences__inner'), main = settings.closest('.preferences__body'), heading = pane.querySelector('.preferences__heading');
        const bounds = node => node.getBoundingClientRect(), box = bounds(pane), parent = bounds(main);
        const rows = ${JSON.stringify(selectors)}.map(selector => settings.querySelector(selector));
        const cards = [...settings.children].filter(node => node.matches('section.settings__section'));
        const cardEdges = cards.map(card => ({ card: bounds(card), head: bounds(card.querySelector('.settings__head')), body: bounds(card.querySelector('.settings__body')), ink: getComputedStyle(card) }));
        return { centered: Math.abs((box.left - parent.left) - (parent.right - box.right)) <= 16, bounded: box.width < 1050, headline: Math.abs(bounds(heading).left - box.left) <= 1, fullRows: rows.every(row => { const body = row?.closest('.settings__body'); if (!row || !body) return false; const b = bounds(body), r = bounds(row); return Math.abs(r.left - b.left) <= 1 && Math.abs(b.right - r.right) <= 1; }), sections: cardEdges.every(({ card, head, body, ink }) => Math.abs(card.left - box.left) <= 1 && Math.abs(card.right - box.right) <= 1 && Math.abs(head.left - card.left) <= 1 && ink.backgroundColor === 'rgba(0, 0, 0, 0)' && Math.abs(body.left - card.left) <= 1 && Math.abs(body.right - card.right) <= 1 && body.top >= head.bottom - 1), fits: document.documentElement.scrollWidth <= innerWidth && main.scrollWidth <= main.clientWidth };
      })()`, decodeRecord)
      const machineRhythm = () => page.evaluate(`(() => {
        const machine = document.getElementById('machine-settings').closest('section');
        const awake = document.querySelector('.machine-awake');
        const rect = node => node.getBoundingClientRect();
        return { awakeInMachine: machine.contains(awake), awakeGap: rect(awake).top - rect(document.getElementById('machine-row-scope')).bottom };
      })()`)
      const desktopMachine = await machineRhythm()
      expect(await measure([".machine-row", ".machine-awake"])).toEqual({ centered: true, bounded: true, headline: true, fullRows: true, sections: true, fits: true })
      expect(await page.evaluate(`(() => {
        const rows = [...document.querySelectorAll('.machine-row__item')];
        return rows.length > 0 && rows.every(row => {
          const name = row.querySelector('.machine-row__name'), range = document.createRange();
          range.selectNodeContents(name);
          const edit = row.querySelector('.machine-row__edit').getBoundingClientRect();
          return edit.left - range.getBoundingClientRect().right <= 24 && edit.height >= 44 && row.querySelector('.machine-row__connect').getBoundingClientRect().height >= 44;
        });
      })()`)).toBe(true)
      await page.setCoarsePointer(true)
      await page.setViewport(390, 844)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      expect(await measure([".machine-row", ".machine-awake"])).toEqual({ centered: true, bounded: true, headline: true, fullRows: true, sections: true, fits: true })
      expect([desktopMachine, await machineRhythm()]).toEqual([
        { awakeInMachine: true, awakeGap: 0 },
        { awakeInMachine: true, awakeGap: 0 },
      ])
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/account`)
      await openSettingsMore(page, "More")
      for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('.device-table .device') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`(() => {
        const device = document.querySelector('.device-table .device');
        const deviceHead = document.querySelector('.device-table__head');
        const rect = node => node.getBoundingClientRect();
        return {
          deviceInset: rect(device.firstElementChild).left - rect(device).left,
          deviceColumnAligned: !deviceHead.getClientRects().length || Math.abs(rect(deviceHead.firstElementChild).left - rect(device.firstElementChild).left) <= 1,
        };
      })()`)).toEqual({ deviceInset: 12, deviceColumnAligned: true })
    } finally { await page.close() }
  })

  test("narrow Conversation keeps prose, requests, and composer inside one symmetric track", async () => {
    const page = await fixture("view=chat&acceptedPreview=1", 390, "Stream remote output safely", "light", 844)
    try {
      await page.setCoarsePointer(true)
      await page.evaluate(`new Promise((resolve, reject) => { const end = performance.now() + 5000; const frame = () => { if (document.querySelector('#pending-requests .request') && document.querySelector('.transcript-message__text .transcript-md > p')) resolve(true); else if (performance.now() > end) reject(new Error('Conversation prose or pending request not mounted')); else requestAnimationFrame(frame); }; frame(); })`)
      expect(await page.evaluate(`(() => { const transcript = document.querySelector('.transcript-navigation'), root = transcript.closest('.workspace__scroll'); const box = transcript.getBoundingClientRect(), host = root.getBoundingClientRect(); const spine = parseFloat(getComputedStyle(document.querySelector('.transcript-navigation__item')).paddingInlineStart); const body = document.querySelector('.composer__body')?.getBoundingClientRect(); const differences = Object.fromEntries(['#pending-requests', '.conversation-jump-slot', '.transcript-message__text .transcript-md > p'].map(selector => { const rect = document.querySelector(selector)?.getBoundingClientRect(); const start = selector.startsWith('.transcript-message') ? box.left + spine : box.left; return [selector, rect ? [Math.round(rect.left - start), Math.round(rect.right - box.right)] : null]; })); const bodySymmetric = !!body && Math.abs((body.left - box.left) - (box.right - body.right)) <= 1 && body.left >= box.left - 1 && body.right <= box.right + 1; return { differences, bodySymmetric, balanced: Math.abs((box.left - host.left) - (host.left + root.clientWidth - box.right)) <= 1 && box.left > host.left, fits: root.scrollWidth <= root.clientWidth }; })()`, decodeRecord)).toEqual({ differences: { "#pending-requests": [0, 0], ".conversation-jump-slot": [0, 0], ".transcript-message__text .transcript-md > p": [0, 0] }, bodySymmetric: true, balanced: true, fits: true })
    } finally { await page.close() }
  }, 30_000)

  test("keeps the top bar brand link at the canonical hit target floor", async () => {
    const page = await fixture("view=chat", 1440, "Stream remote output safely", "dark", 900)
    try {
      const target = await page.evaluate(`(()=>{const rect=document.querySelector('.top-bar__brand').getBoundingClientRect();return[rect.width,rect.height]})()`, decodeArray(decodeNumber))
      expect(target[0]).toBeGreaterThanOrEqual(44)
      expect(target[1]).toBeGreaterThanOrEqual(44)
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .workspace__rail-head').length`)).toBe(0)
    } finally { await page.close() }
  })

  test("keeps one coarse-pointer top bar across portrait and landscape phones and creates only from the composer by keyboard", async () => {
    for (const theme of ["light", "dark"] as const) {
      const page = await fixture("view=chat", 390, "Stream remote output safely", theme, 844)
      try {
        await page.setCoarsePointer(true)
        await page.evaluate(`document.fonts.ready`)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); Object.assign(document.querySelector('.fixture').style, {height:'100dvh', minHeight:'0', overflow:'hidden'}); })()`)
        const measure = `(() => {
          const bar = document.querySelector('.top-bar').getBoundingClientRect();
          const controls = [...document.querySelectorAll('.top-bar__brand, .top-bar__switcher, .top-bar__end > button, .top-bar__end > .button--icon')].filter(control => control.getBoundingClientRect().width > 0);
          return { shell: document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav').length, top: bar.top >= 0, fits: bar.left >= 0 && bar.right <= innerWidth, targets: controls.length > 1 && controls.every(control => { const box = control.getBoundingClientRect(); return box.width >= 36 && box.height >= 44 }), clearance: document.querySelector('.top-bar').hasAttribute('data-toast-clearance'), overflow: document.documentElement.scrollWidth > innerWidth };
        })()`
        expect(await page.evaluate(measure)).toEqual({ shell: 0, top: true, fits: true, targets: true, clearance: true, overflow: false })
        await page.setViewport(844, 390)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        expect(await page.evaluate(measure)).toEqual({ shell: 0, top: true, fits: true, targets: true, clearance: true, overflow: false })
        await page.evaluate(`(() => { window.landscapeNativeViewport=window.visualViewport; const stub=Object.assign(new EventTarget(), {height:200, width:844, offsetTop:0, offsetLeft:0, scale:1, pageTop:0, pageLeft:0}); Object.defineProperty(window,'visualViewport',{configurable:true,value:stub}); window.landscapeViewport=stub; window.dispatchEvent(new Event('resize')); })()`)
        expect(await page.evaluate(`document.querySelector('.app').hasAttribute('data-keyboard-open') && document.querySelector('.workspace').getBoundingClientRect().left === 0`)).toBe(true)
        await page.evaluate(`window.landscapeViewport.height=390; window.dispatchEvent(new Event('resize')); document.querySelector('.top-bar__switcher').click()`)
        for (let attempt=0; attempt<40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger') !== null`); attempt+=1) await Bun.sleep(25)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        for (let attempt=0; attempt<40 && !await page.evaluate(`location.pathname === '/remote' && document.querySelector('.route-panel:not([inert]) .new-session-composer') !== null`); attempt+=1) await Bun.sleep(25)
        expect(await page.evaluate(`location.pathname`)).toBe("/remote")
        expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.create' || item.operation === 'session.prompt').length`)).toBe(0)
        await page.evaluate(`void Object.defineProperty(window,'visualViewport',{configurable:true,value:window.landscapeNativeViewport})`)
        await page.setViewport(390, 844)
        expect(await page.evaluate(measure)).toEqual({ shell: 0, top: true, fits: true, targets: true, clearance: true, overflow: false })
      } finally { await page.close() }
    }
  }, 30_000)

  test("renders the undecided consent notice and records explicit Agree and Not now decisions", async () => {
    const page = await fixture("view=settings&noSelection=1&telemetryConsent=undecided", 390, "Help improve YCoding")
    try {
      expect(await page.evaluate(`document.querySelector('.telemetry-consent')?.innerText ?? ''`)).toContain("Nothing leaves your machine.")
      await page.evaluate(`document.querySelectorAll('.telemetry-consent button')[0].click()`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelector('.telemetry-consent') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`window.requestLog.find(request => request.operation === 'telemetry.consent.set')?.input`)).toEqual({ enabled: true, noticeVersion: 1 })
      expect(await page.evaluate(`document.querySelector('.telemetry-consent') === null`)).toBe(true)
    } finally { await page.close() }

    const second = await fixture("view=settings&noSelection=1&telemetryConsent=undecided", 390, "Help improve YCoding")
    try {
      await second.evaluate(`document.querySelectorAll('.telemetry-consent button')[1].click()`)
      for (let attempt = 0; attempt < 30 && await second.evaluate(`document.querySelector('.telemetry-consent') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(25)
      expect(await second.evaluate(`window.requestLog.find(request => request.operation === 'telemetry.consent.set')?.input`)).toEqual({ enabled: false, noticeVersion: 1 })
      expect(await second.evaluate(`document.querySelector('.telemetry-consent') === null`)).toBe(true)
    } finally { await second.close() }
  }, 30_000)

  test("keeps account-shared machine aliases in Settings and the command palette", async () => {
    const page = await requireBrowser().openPage()
    const url = `http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/machine`
    const row = `[aria-labelledby="machine-settings"] .machine-row`
    const nameOf = (name: string) => `[...document.querySelectorAll('${row}__item')].find(node => node.querySelector('.machine-row__name')?.textContent === ${JSON.stringify(name)})`
    try {
      await page.setViewport(1440, 1366)
      await page.navigate(url)
      await page.evaluate(`localStorage.removeItem('ycoding.remote.device-aliases')`)
      await openSettingsMore(page, "More")
      for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('${row}__edit') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('${row}__item .machine-row__edit').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('${row}__input') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const input = document.querySelector('${row}__input'); input.value = 'Studio Alias'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); input.form.requestSubmit() })()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`${nameOf("Studio Alias")} !== undefined`); attempt += 1) await Bun.sleep(50)
      const aliased = await page.evaluate(`(() => {
        const item = ${nameOf("Studio Alias")}
        const name = document.querySelector('#machine-selected-name')
        return { row: item?.querySelector('.machine-row__name')?.textContent?.trim() ?? '', rowHostnames: document.querySelectorAll('.machine-row__hostname').length, name: name?.textContent?.trim() ?? '' }
      })()`)
      expect(aliased).toEqual({ row: "Studio Alias", rowHostnames: 0, name: "Studio Alias" })
      await page.evaluate(`${nameOf("Laptop")}.querySelector('.machine-row__connect').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`${nameOf("Laptop")}?.getAttribute('aria-current') === 'true'`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true }))`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.overlay--command-palette[open]') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`[...document.querySelectorAll('dialog.overlay--command-palette [role=option] .command-palette__title')].map(title => title.textContent.trim())`)).toContain("Switch machine: Studio Alias")
      await page.pressEscape()
      for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('dialog.overlay--command-palette[open]') === null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.preferences__rail .preferences__person').click()`)
      await openSettingsMore(page, "More")
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.device__name')?.textContent?.trim() === 'Studio Alias'`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`(() => { const name = document.querySelector('.device__name'); return { name: name?.textContent?.trim() ?? '', hostnames: document.querySelectorAll('.device__hostname').length, title: name?.getAttribute('data-tooltip') ?? null } })()`)).toEqual({ name: "Studio Alias", hostnames: 0, title: "Studio Mac" })
      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')?.click()`)
      await openSettingsMore(page, "More")
      for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('${row}__edit') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`${nameOf("Studio Alias")}.querySelector('.machine-row__edit').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('${row}__input') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const input = document.querySelector('${row}__input'); input.value = ''; input.dispatchEvent(new InputEvent('input', { bubbles: true })); input.form.requestSubmit() })()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`${nameOf("Studio Mac")} !== undefined`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`(() => ({ row: ${nameOf("Studio Mac")}?.querySelector('.machine-row__name')?.textContent?.trim() ?? '', selected: document.querySelector('#machine-selected-name')?.textContent?.trim() ?? '', rowHostname: document.querySelector('${row}__hostname') !== null }))()`)).toEqual({ row: "Studio Mac", selected: "Laptop", rowHostname: false })
    } finally { await page.close() }
  }, 30_000)

  test("keeps saved latency pages bounded while navigating older samples", async () => {
    const page = await fixture("view=settings&noSelection=1&latencyPages=1#settings/system", 390, "App mode")
    try {
      await openDiagnostics(page)
      await page.evaluate(`document.querySelector('button[aria-label="Read saved latency"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('button[aria-label="Load older latency"]') !== null`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value).data.length`)).toBe(60)
      await page.evaluate(`document.querySelector('button[aria-label="Load older latency"]')?.click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value).data.length`) !== 1; attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value).data.length`)).toBe(1)
      await page.evaluate(`document.querySelector('button[aria-label="Read saved latency"]')?.click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value).data.length`) !== 60; attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value).data.length`)).toBe(60)
    } finally { await page.close() }
  }, 30_000)

  test("uploads a browser long task only to the connected machine and reads it back", async () => {
    const page = await fixture("view=settings&noSelection=1&latencyUploadMs=20#settings/system", 390, "App mode")
    try {
      await openDiagnostics(page)
      const supported = await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Web latency report"]').value).longTasksSupported`)
      if (!supported) return
      await page.evaluate(`new Promise(resolve => setTimeout(() => { const start = performance.now(); while (performance.now() - start < 70) {} resolve() }, 0))`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`window.requestLog.some(request => request.operation === 'telemetry.append' && request.input?.samples?.some(sample => sample.kind === 'long-task'))`); attempt += 1) await Bun.sleep(25)
      const uploads = await page.evaluate(`window.requestLog.filter(request => request.operation === 'telemetry.append')`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, operation: (decodeString)(record["operation"]), input: ((value: unknown) => { const record = decodeRecord(value); return { ...record, samples: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, kind: (decodeString)(record["kind"]), ...("durationMs" in record ? { durationMs: (decodeOptional(decodeNumber))(record["durationMs"]) } : {}) } }))(record["samples"]) } })(record["input"]) } }))
      expect(uploads).toHaveLength(1)
      expect(uploads[0]?.input.samples.some((sample) => sample.kind === "long-task" && Number(sample.durationMs) >= 50)).toBe(true)
      expect(JSON.stringify(uploads)).not.toMatch(/ses_fixture|dev_studio|user_1|"(?:text|url|attribution)":/)
      await page.evaluate(`document.querySelector('button[aria-label="Read saved latency"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('textarea[aria-label="Machine latency report"]')?.value.includes('long-task') === true`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('textarea[aria-label="Machine latency report"]')?.value.includes('long-task') === true`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("records a rendered transcript load in the machine telemetry report", async () => {
    const page = await fixture("view=chat&team=two", 390, "Stream remote output safely")
    try {
      await page.evaluate(`window.remoteReloadMessages()`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      await openSheet(page)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/settings"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.preferences__rail') !== null`); attempt += 1) await Bun.sleep(25)
      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'App & diagnostics' && btn.getClientRects().length).click()`)
      await openDiagnostics(page)
      for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('#latency-report')?.value.includes('transcript.load') === true`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('#latency-report')?.value.includes('transcript.load') === true`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("reads machine-stored latency without confusing Clear this tab with deletion", async () => {
    const page = await fixture("view=settings&noSelection=1#settings/system", 390, "App mode")
    try {
      await openDiagnostics(page)
      await page.evaluate(`document.querySelector('button[aria-label="Read saved latency"]')?.click()`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('textarea[aria-label="Machine latency report"]')?.value.includes('session.list') === true`); attempt += 1) await Bun.sleep(25)
      const saved = await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Machine latency report"]').value)`, (value: unknown) => { const record = decodeRecord(value); return { ...record, data: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, receivedAt: (decodeNumber)(record["receivedAt"]), sample: ((value: unknown) => { const record = decodeRecord(value); return { ...record, operation: (decodeString)(record["operation"]) } })(record["sample"]) } }))(record["data"]) } })
      expect(saved.data[0]?.sample.operation).toBe("session.list")
      expect(saved.data[0]?.receivedAt).toBeGreaterThan(0)
      await page.evaluate(`document.querySelector('button[aria-label="Clear latency report"]')?.click()`)
      expect(await page.evaluate(`document.querySelector('textarea[aria-label="Machine latency report"]')?.value ?? ''`)).toContain("session.list")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("shows a private bounded latency report in Settings and clears it without affecting the connection", async () => {
    const page = await fixture("view=settings&noSelection=1#settings/system", 390, "App mode")
    try {
      await openDiagnostics(page)
      const visibility = `['#latency-report', '[aria-label="Copy latency report"]', '#telemetry-consent-label'].map(selector => document.querySelector(selector).getClientRects().length > 0)`
      const toggle = `document.querySelector('[aria-controls="latency-samples"]')`
      expect(await page.evaluate(visibility)).toEqual([false, false, true])
      expect(await page.evaluate(`${toggle}.getAttribute('aria-expanded')`)).toBe("false")
      await page.evaluate(`${toggle}.click()`)
      expect(await page.evaluate(visibility)).toEqual([true, true, true])
      const report = await page.evaluate(`(() => {
        const field = document.querySelector('textarea[aria-label="Web latency report"]')
        return field ? JSON.parse(field.value) : null
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, version: (decodeNumber)(record["version"]), longTasksSupported: (decodeBoolean)(record["longTasksSupported"]), samples: (decodeArray(decodeRecord))(record["samples"]) } })
      expect(report.version).toBe(1)
      expect(report.samples.some((sample) => sample.kind === "request" && sample.operation === "account.read")).toBe(true)
      expect(report.samples.find((sample) => sample.operation === "account.read")).toHaveProperty("settlementMs")
      expect(report.samples.length).toBeLessThanOrEqual(60)
      expect(JSON.stringify(report)).not.toMatch(/ses_fixture|dev_studio|user_1|http:\/\/|wss:\/\//)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      if (report.longTasksSupported) {
        await page.evaluate(`new Promise(resolve => setTimeout(() => { const start = performance.now(); while (performance.now() - start < 70) {} resolve() }, 0))`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Web latency report"]').value).samples.some(sample => sample.kind === 'long-task' && sample.durationMs >= 50)`); attempt += 1) await Bun.sleep(25)
        const tasks = await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Web latency report"]').value).samples.filter(sample => sample.kind === 'long-task')`, decodeArray(decodeRecord))
        expect(tasks.some((task) => Number(task.durationMs) >= 50)).toBe(true)
        expect(tasks.every((task) => Object.keys(task).sort().join(",") === "at,durationMs,kind")).toBe(true)
      }
      const copied = await page.evaluate(`new Promise(resolve => {
        Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: (text) => { resolve(text); return Promise.resolve() } } })
        document.querySelector('button[aria-label="Copy latency report"]').click()
      })`, decodeString)
      expect(JSON.parse(copied).samples.length).toBeGreaterThan(0)
      expect(copied).not.toMatch(/ses_fixture|dev_studio|user_1/)
      await page.evaluate(`document.querySelector('button[aria-label="Clear latency report"]')?.click()`)
      expect(await page.evaluate(`JSON.parse(document.querySelector('textarea[aria-label="Web latency report"]').value).samples`)).toEqual([])
      await page.evaluate(`${toggle}.click()`)
      expect(await page.evaluate(visibility)).toEqual([false, false, true])
      await page.evaluate(`document.querySelector('[aria-label="Close settings"]').click()`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.remote-connection-label') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.remote-connection-label')?.textContent ?? ''`)).toContain("Connected")
    } finally { await page.close() }
  }, 30_000)

  test("scrolls Settings from the window edge with centered sections and readable explanations", async () => {
    for (const [width, height] of [[1440, 900], [1920, 1080]] as const) {
      const page = await fixture("view=settings&noSelection=1#settings/appearance", width, "Appearance", undefined, height)
      try {
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        const layout = await page.evaluate(`(() => {
          const scroller = document.querySelector('.app--settings .preferences__body')
          const box = scroller.getBoundingClientRect()
          const pane = document.querySelector('.app--settings .preferences__inner').getBoundingClientRect()
          const explanation = document.querySelector('section[aria-labelledby="appearance-settings"] p')
          if (!explanation) throw new Error('Appearance explanation missing')
          const probe = document.createElement('span')
          probe.style.cssText = 'display:block;inline-size:var(--yc-measure)'
          explanation.append(probe)
          const measure = probe.getBoundingClientRect().width
          probe.remove()
          const edge = document.elementFromPoint(innerWidth - 24, box.top + box.height / 2)
          return { scrollable: scroller.scrollHeight > scroller.clientHeight, left: box.left, right: box.right, viewport: innerWidth, edgeScrolls: scroller.contains(edge), column: pane.width, gapDelta: (pane.left - box.left) - (box.left + scroller.clientWidth - pane.right), explanation: explanation.getBoundingClientRect().width, measure }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrollable: (decodeBoolean)(record["scrollable"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), viewport: (decodeNumber)(record["viewport"]), edgeScrolls: (decodeBoolean)(record["edgeScrolls"]), column: (decodeNumber)(record["column"]), gapDelta: (decodeNumber)(record["gapDelta"]), explanation: (decodeNumber)(record["explanation"]), measure: (decodeNumber)(record["measure"]) } })
        expect(layout.scrollable).toBe(true)
        expect(Math.abs(layout.right - layout.viewport)).toBeLessThanOrEqual(1)
        expect(layout.edgeScrolls).toBe(true)
        expect(layout.column).toBeLessThanOrEqual(1024)
        expect(Math.abs(layout.gapDelta)).toBeLessThanOrEqual(1)
        expect(layout.explanation).toBeLessThanOrEqual(layout.measure + 1)
      } finally { await page.close() }
    }
  }, 30_000)

  test("removes the phone and desktop running dots and timer after a missed terminal reconnect", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await fixture("view=chat&gates=none", width, "Stream remote output safely", undefined, height)
      try {
        const statusReads = await page.evaluate(`window.remoteOperationReport().operations['session.status'] ?? 0`, decodeNumber)
        await page.evaluate(`window.remoteMissTerminal()`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.top-bar__activity')?.textContent?.trim() === 'processing' && document.querySelector('.top-bar__activity')?.getAttribute('data-tone') === 'accent'`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`({ word: document.querySelector('.top-bar__activity')?.textContent?.trim() ?? '', tone: document.querySelector('.top-bar__activity')?.getAttribute('data-tone') ?? '', dot: document.querySelector('.top-bar__activity .top-bar__activity-dot') !== null })`)).toEqual({ word: "processing", tone: "accent", dot: true })
        await page.evaluate(`document.querySelector('.fixture__controls button:nth-child(2)')?.click()`)
        for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector('.top-bar__activity')?.textContent?.trim() === 'idle' && (window.remoteOperationReport().operations['session.status'] ?? 0) > ${statusReads} && document.querySelector('.remote-connection')?.getAttribute('aria-label') === 'Connected'`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`({ word: document.querySelector('.top-bar__activity')?.textContent?.trim() ?? '', tone: document.querySelector('.top-bar__activity')?.getAttribute('data-tone') ?? '', dot: document.querySelector('.top-bar__activity .top-bar__activity-dot') !== null })`)).toEqual({ word: "idle", tone: "success", dot: true })
      } finally { await page.close() }
    }
  }, 30_000)

  test("records goal inputs and keeps the selected Autonomous modes through goal set and stop", async () => {
    const page = await fixture("view=chat", 1440, "Stream remote output safely")
    try {
      const chip = `document.querySelector('.workspace__main .session-status__autonomous-trigger')`
      for (const next of ["Always Ask", "Approve for me", "Auto"]) {
        await page.evaluate(`${chip}?.click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`${chip}?.textContent?.trim() === ${JSON.stringify(next)}`); attempt += 1) await Bun.sleep(50)
      }
      await page.evaluate(`document.querySelector('.workspace__main .session-status__goal-trigger')?.click()`)
      await page.evaluate(`(() => { const input = document.querySelector('.session-status__goal-popover input[aria-label="Goal"]'); input.value = 'Ship a reliable Session'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); })()`)
      expect(await page.evaluate(`document.querySelector('.session-status__goal-popover button[type="submit"]')?.disabled`)).toBe(false)
      await page.evaluate(`document.querySelector('.session-status__goal-popover button[type="submit"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`window.remoteMutationReport().some(item => item.operation === 'session.autonomy.set' && typeof item.input.goal === 'string')`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`window.remoteMutationReport().find(item => item.operation === 'session.autonomy.set' && typeof item.input.goal === 'string')`)).toEqual({ operation: "session.autonomy.set", input: { goal: "Ship a reliable Session", generation: 1 } })
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.session-status__goal-count')?.textContent === '0'`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`({ goal: document.querySelector('.session-status__goal-count')?.textContent ?? '', approval: document.querySelector('.session-status__autonomous-label')?.textContent ?? '' })`)).toEqual({ goal: "0", approval: "Auto" })
      await page.evaluate(`document.querySelector('.workspace__main .session-status__goal-trigger')?.click()`)
      expect(await page.evaluate(`document.querySelector('.session-status__goal-popover')?.textContent ?? ''`)).toContain("Ship a reliable Session")
      await page.evaluate(`document.querySelector('.session-status__goal-popover button')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`window.remoteMutationReport().some(item => item.operation === 'session.autonomy.set' && item.input.goal === null)`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`window.remoteMutationReport().find(item => item.operation === 'session.autonomy.set' && item.input.goal === null)`)).toEqual({ operation: "session.autonomy.set", input: { goal: null } })
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.session-status__goal-trigger')?.getAttribute('aria-label') === 'Goal off'`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`({ goal: document.querySelector('.session-status__goal-trigger')?.getAttribute('aria-label') ?? null, count: document.querySelector('.session-status__goal-count') !== null, approval: document.querySelector('.session-status__autonomous-label')?.textContent ?? '' })`)).toEqual({ goal: "Goal off", count: false, approval: "Auto" })
      await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__more:not([hidden])')?.click()`)
      expect(await page.evaluate(labelAsymmetry(".workspace__main .session-status__goal-trigger"))).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 30_000)

  test("anchors the Goal panel to its pill in the resident composer", async () => {
    for (const [width, height] of [[1440, 900], [1024, 768], [390, 844]] as const) for (const kind of ["goal"] as const) {
      const page = await fixture("view=chat", width, "Stream remote output safely", undefined, height)
      try {
        const trigger = `.workspace__main .session-status__${kind}-trigger`
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__more:not([hidden])')?.click()`)
        await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
        const asymmetry = await page.evaluate(labelAsymmetry(trigger))
        const bounds = await page.evaluate(`(() => { const button = document.querySelector('${trigger}'), box = button.getBoundingClientRect(); return { box: box.toJSON(), visible: button.checkVisibility({ visibilityProperty:true }) && button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)) } })()`, decodeRecord)
        const output = process.env.YCODING_WEB_CAPTURE_DIR
        if (output) {
          await Bun.write(`${output}/resident-goal-${width}.json`, JSON.stringify({ bounds, asymmetry }))
          await Bun.write(`${output}/resident-goal-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
        expect(bounds.visible).toBe(true)
        expect(Number.isFinite(asymmetry)).toBe(true)
        expect(asymmetry).toBeLessThanOrEqual(1)
        await page.evaluate(`(() => { const trigger = document.querySelector('${trigger}'); trigger.focus({ preventScroll: true }); trigger.click() })()`)
        if (width < 768) {
          for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog[aria-label="Goal"]')?.open === true`); attempt += 1) await Bun.sleep(50)
          await page.evaluate(`Promise.all(document.querySelector('dialog[aria-label="Goal"]').getAnimations({ subtree: true }).filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished))`)
          expect(await page.evaluate(`(() => {
            const dialog = document.querySelector('dialog[aria-label="Goal"]'), surface = dialog.querySelector('.overlay__surface').getBoundingClientRect(), viewport = visualViewport;
            return { modal: dialog.matches(':modal'), sheet: dialog.querySelector('.session-status__goal-sheet') !== null, popover: document.querySelector('.session-status__popover') !== null,
              inside: surface.left >= viewport.offsetLeft && surface.top >= viewport.offsetTop && surface.right <= viewport.offsetLeft + viewport.width && surface.bottom <= viewport.offsetTop + viewport.height,
              contentSized: surface.height < viewport.height, focused: dialog.contains(document.activeElement) };
          })()`)).toEqual({ modal: true, sheet: true, popover: false, inside: true, contentSized: true, focused: true })
          await page.evaluate(`(() => { const controls = [...document.querySelector('dialog[aria-label="Goal"]').querySelectorAll('button:not([disabled]),input:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])')].filter(control => control.getClientRects().length > 0); controls.at(-1).focus() })()`)
          await page.pressKey("Tab", "Tab", 9)
          expect(await page.evaluate(`document.activeElement === document.querySelector('dialog[aria-label="Goal"] .overlay__close')`)).toBe(true)
          for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog[aria-label="Goal"] [role="tooltip"]')?.textContent === 'Close Goal'`); attempt += 1) await Bun.sleep(25)
          expect(await page.evaluate(`document.querySelector('dialog[aria-label="Goal"] [role="tooltip"]')?.textContent`)).toBe("Close Goal")
          await page.pressKey("Escape", "Escape", 27)
          expect(await page.evaluate(`document.querySelector('dialog[aria-label="Goal"] [role="tooltip"]') === null && document.querySelector('dialog[aria-label="Goal"]')?.open === true && document.activeElement === document.querySelector('dialog[aria-label="Goal"] .overlay__close')`)).toBe(true)
          await page.pressKey("Escape", "Escape", 27)
          expect(await page.evaluate(`document.activeElement === document.querySelector('${trigger}') && !document.querySelector('dialog[aria-label="Goal"]')?.open`)).toBe(true)
          continue
        }
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.session-status__popover') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`Promise.all([...document.querySelector('.session-status__popover').getAnimations()].map(animation => animation.finished))`)
        const placement = await page.evaluate(`(() => { const pill = document.querySelector('${trigger}').getBoundingClientRect(), panel = document.querySelector('.session-status__popover').getBoundingClientRect(); return { gap: Math.max(pill.top - panel.bottom, panel.top - pill.bottom), overlap: panel.left < pill.right && panel.right > pill.left, inside: panel.left >= 0 && panel.top >= 0 && panel.right <= innerWidth && panel.bottom <= innerHeight, pill: [pill.left, pill.top, pill.right, pill.bottom].map(Math.round), panel: [panel.left, panel.top, panel.right, panel.bottom].map(Math.round), viewport: [innerWidth, innerHeight] } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, gap: (decodeNumber)(record["gap"]), overlap: (decodeBoolean)(record["overlap"]), inside: (decodeBoolean)(record["inside"]) } })
        expect({ width, kind, ...placement }).toMatchObject({ width, kind, overlap: true, inside: true })
        expect(placement.gap).toBeGreaterThanOrEqual(4)
        expect(placement.gap).toBeLessThanOrEqual(16)
      } finally { await page.close() }
    }
  }, 30_000)

  test("shows one screen loading placeholder only while the first account and connection read is pending", async () => {
    for (const [width, height] of [[1440, 900], [820, 1180], [390, 844]] as const) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&noSelection=1&accountDelay=3500`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.workspace__main .loading-placeholder--screen') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(() => ({
          screen: document.querySelectorAll('.workspace__main .loading-placeholder--screen').length,
          announced: document.querySelectorAll('.workspace__main .loading-placeholder--screen[role="status"]').length,
          duplicate: document.querySelectorAll('.top-bar .loading-placeholder--screen,.overlay--sessions-sheet .loading-placeholder--screen').length,
        }))()`)).toEqual({ screen: 1, announced: 1, duplicate: 0 })
        expect(await page.evaluate(`document.querySelector('.loading-placeholder--screen')?.getBoundingClientRect().height >= 240 && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        for (let attempt = 0; attempt < 20 && await page.evaluate(`Number(getComputedStyle(document.querySelector('.loading-placeholder--screen .loading-placeholder__shape')).opacity)`, decodeNumber) < 0.9; attempt += 1) await Bun.sleep(25)
        await Bun.write(new URL(`../../../.cache/tmp/shell-loading-screen-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        const settled = `[...document.querySelectorAll('.workspace__main .loading-placeholder--screen')].every((element) => element.closest('[inert]') !== null && element.closest('[aria-hidden="true"]') !== null) && [...document.querySelectorAll('.new-session-composer')].some((element) => element.closest('[inert]') === null)`
        for (let attempt = 0; attempt < 80 && !await page.evaluate(settled); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(settled)).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("holds one announced Session skeleton group in the page and Sessions sheet until the first list settles", async () => {
    for (const [width, height, view, selector] of [[1440, 900, "sessions", ".sessions-results .sessions-table"], [1440, 900, "chat", ".overlay--sessions-sheet .session-list"], [390, 844, "sessions", ".sessions-results .sessions-table"]] as const) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=${view}&inventoryCount=80&sessionListGate=1`)
        if (view === "chat") await openSheet(page)
        for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector(${JSON.stringify(selector + ' .loading-placeholder--session')}) !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(() => { const root = document.querySelector(${JSON.stringify(selector)}); return {
          count: root?.querySelectorAll('.loading-placeholder--session').length ?? 0,
          announcements: root?.querySelectorAll('.loading-placeholder--session[role="status"]').length ?? 0,
          busy: root?.getAttribute('aria-busy') === 'true' || root?.closest('[aria-busy="true"]') !== null,
          table: root?.getAttribute('role') === 'table',
        } })()`)).toEqual({ count: 3, announcements: 1, busy: true, table: false })
        expect(await page.evaluate(`document.querySelector(${JSON.stringify(selector + ' .loading-placeholder--session')})?.getBoundingClientRect().height >= 64 && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        if (view === "sessions") expect(await page.evaluate(`(() => {
          const head = document.querySelector('.sessions-page .page-head')
          const toolbar = document.querySelector('.sessions-page .sessions-page__toolbar')
          const skeleton = document.querySelector('.sessions-results .loading-placeholder__shape')
          const heading = document.querySelector('.sessions-page__title')
          if (!(head instanceof HTMLElement) || !(toolbar instanceof HTMLElement) || !(skeleton instanceof HTMLElement) || !(heading instanceof HTMLElement)) return false
          const headBox = head.getBoundingClientRect()
          const toolbarBox = toolbar.getBoundingClientRect()
          const skeletonBox = skeleton.getBoundingClientRect()
          const headingBox = heading.getBoundingClientRect()
          const between = [...document.querySelectorAll('.sessions-page *')].some((node) => {
            if (!(node instanceof HTMLElement) || !node.checkVisibility() || node === head || head.contains(node) || node.contains(skeleton) || node.matches('input,select,textarea,.sessions-page__toolbar button.new-session__trigger[aria-label]')) return false
            const box = node.getBoundingClientRect()
            if (box.height < 24 || box.bottom <= headBox.bottom + 1 || box.top >= skeletonBox.top - 1) return false
            const style = getComputedStyle(node)
            const bordered = [style.borderTopWidth, style.borderRightWidth, style.borderBottomWidth, style.borderLeftWidth].some((width, index) => parseFloat(width) > 0 && [style.borderTopStyle, style.borderRightStyle, style.borderBottomStyle, style.borderLeftStyle][index] !== 'none')
            return bordered && !(node.innerText || '').trim()
          })
          return !between && toolbar.contains(heading) && toolbarBox.top >= headBox.bottom - 1 && headingBox.top >= headBox.bottom - 1 && skeletonBox.top >= toolbarBox.bottom - 1 && skeletonBox.top >= headingBox.bottom - 1
        })()`), "Sessions header sits cleanly above the workspace heading and loading skeleton").toBe(true)
        for (let attempt = 0; attempt < 20 && await page.evaluate(`Number(getComputedStyle(document.querySelector(${JSON.stringify(selector + ' .loading-placeholder__shape')})).opacity)`, decodeNumber) < 0.9; attempt += 1) await Bun.sleep(25)
        await Bun.write(new URL(`../../../.cache/tmp/shell-loading-${view}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        expect(await page.evaluate(`window.remotePendingSessionLists()`)).toBe(1)
        await page.evaluate(`window.remoteReleaseSessionList()`)
        const settled = `document.querySelector(${JSON.stringify(selector + ' .loading-placeholder--session')}) === null && document.querySelectorAll(${JSON.stringify(view === 'sessions' ? '.sessions-table__row' : '.overlay--sessions-sheet .session-row')}).length > 0`
        for (let attempt = 0; attempt < 300 && !await page.evaluate(settled); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(settled), JSON.stringify({ width, view, report: await page.evaluate(`window.remoteInventoryReport()`), held: await page.evaluate(`window.remotePendingSessionLists()`), panel: await page.evaluate(`document.querySelector(${JSON.stringify(selector)})?.textContent?.slice(0,200)`) })).toBe(true)
      } finally { await page.close() }
    }
  }, 60_000)

  test("keeps resident Session rows during a same-machine inventory refresh", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=80&sessionListDelay=1800&sessionListGate=1`)
        await page.evaluate(`window.remoteReleaseSessionList()`)
        for (let attempt = 0; attempt < 80 && await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`, decodeNumber) < 25; attempt += 1) await Bun.sleep(50)
        const before = await page.evaluate(`({ rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0), title: document.querySelector('.sessions-table__row')?.textContent?.trim() ?? '', requests: window.remoteInventoryReport().workspaceRequests })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), title: (decodeString)(record["title"]), requests: (decodeNumber)(record["requests"]) } })
        expect(before.rows).toBeGreaterThanOrEqual(25)
        await page.evaluate(`window.remoteHoldSessionLists(); window.remoteInvalidateSessions()`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`window.remotePendingSessionLists() > 0 && window.remoteInventoryReport().workspaceRequests > ${before.requests}`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`({ rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0), title: document.querySelector('.sessions-table__row')?.textContent?.trim() ?? '', inFlight: window.remotePendingSessionLists() > 0, listStatus: window.remoteInventoryReport().listStatus, placeholder: document.querySelector('.sessions-results .loading-placeholder') !== null, fits: document.documentElement.scrollWidth <= innerWidth })`)).toEqual({ rows: before.rows, title: before.title, inFlight: true, listStatus: "ready", placeholder: false, fits: true })
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps existing Session rows while a next-page skeleton is loading", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=80&sessionListGate=1`)
      for (let attempt = 0; attempt < 100 && !await page.evaluate(`window.remotePendingSessionLists?.() === 1`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`window.remotePendingSessionLists()`)).toBe(1)
      await page.evaluate(`window.remoteReleaseSessionList()`)
      for (let attempt = 0; attempt < 80 && await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`, decodeNumber) < 25; attempt += 1) await Bun.sleep(50)
      const existing = await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`, decodeNumber)
      expect(existing, JSON.stringify(await page.evaluate(`({ report: window.remoteInventoryReport(), held: window.remotePendingSessionLists(), panel:document.querySelector('.sessions-results')?.textContent?.slice(0,200) })`))).toBeGreaterThanOrEqual(25)
      await page.evaluate(`(() => { window.remoteHoldSessionLists(); const root = document.querySelector('.workspace__scroll'); root.tabIndex = 0; root.focus(); })()`)
      await page.pressKey("End", "End", 35)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.sessions-page__content .loading-placeholder--session') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`(() => ({
        rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0),
        placeholders: document.querySelectorAll('.sessions-page__content .loading-placeholder--session[role="status"]').length,
        label: document.querySelector('.sessions-page__content .loading-placeholder--session')?.textContent?.trim() ?? '',
      }))()`)).toEqual({ rows: existing, placeholders: 1, label: "Gathering more Sessions…" })
      await Bun.write(new URL(`../../../.cache/tmp/shell-loading-next-page-1440x900.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      expect(await page.evaluate(`window.remotePendingSessionLists()`)).toBe(1)
      await page.evaluate(`window.remoteReleaseSessionList()`)
      for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('.sessions-page__content .loading-placeholder--session') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0) > ${existing} && document.querySelector('.sessions-page__content .loading-placeholder--session') === null`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("places the searchable suite rail beside the Sessions library workspace heading and toolbar", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`Boolean(document.querySelector('.suite-page .preferences__rail') && document.querySelector('.sessions-page__title'))`); attempt += 1) await Bun.sleep(50)
      const positions = await page.evaluate(`(() => ({ railRight: document.querySelector('.suite-page .preferences__rail')?.getBoundingClientRect().right ?? Infinity, headingLeft: document.querySelector('.sessions-page__title')?.getBoundingClientRect().left ?? -1, headBottom: document.querySelector('.sessions-page .page-head')?.getBoundingClientRect().bottom ?? Infinity, toolbarTop: document.querySelector('.sessions-page__toolbar')?.getBoundingClientRect().top ?? -1 }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, railRight: (decodeNumber)(record["railRight"]), headingLeft: (decodeNumber)(record["headingLeft"]), headBottom: (decodeNumber)(record["headBottom"]), toolbarTop: (decodeNumber)(record["toolbarTop"]) } })
      expect(positions.railRight).toBeLessThanOrEqual(positions.headingLeft)
      expect(positions.headBottom).toBeLessThanOrEqual(positions.toolbarTop + 1)
    } finally { await page.close() }
  }, 30_000)

  test("shows the loaded Session count beside the workspace title and shares one row with the Workspace select from 1024px", async () => {
    for (const [width, height] of [[1440, 900], [820, 1180], [390, 844]] as const) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`Boolean(document.querySelector('.sessions-page__title') && document.querySelector('.sessions-page__content input[type="search"]'))`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(OPEN_SESSIONS_MORE)
        const layout = await page.evaluate(`(() => { const title = document.querySelector('.sessions-page__title').getBoundingClientRect(), chip = document.querySelector('.sessions-page__toolbar .sessions-page__count'), count = chip?.getBoundingClientRect(); return { count: chip?.textContent?.trim() ?? '', beside: count !== undefined && count.left >= title.right && count.top < title.bottom && count.bottom > title.top, search: document.querySelector('.sessions-page__content input[type="search"]').getBoundingClientRect().width, select: document.querySelector('.sessions-page__workspace-select').getBoundingClientRect().width, content: document.querySelector('.sessions-page__content').getBoundingClientRect().width, overflow: document.documentElement.scrollWidth > innerWidth } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, count: (decodeString)(record["count"]), beside: (decodeBoolean)(record["beside"]), search: (decodeNumber)(record["search"]), select: (decodeNumber)(record["select"]), content: (decodeNumber)(record["content"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(layout.count).toMatch(/^\d+ sessions? loaded$/)
        expect(layout.beside).toBe(true)
        if (width >= 1024) expect(layout.content - layout.search - layout.select - 12).toBeLessThanOrEqual(1)
        else expect(layout.content - layout.search).toBeLessThanOrEqual(1)
        expect(layout.overflow).toBe(false)
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps the no-selection Sessions sheet aligned to its pane and the main empty content centered", async () => {
    for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [820, 1180]]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&noSelection=1&theme=${theme}`)
        const container = ".overlay--sessions-sheet"
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.app--empty') !== null && document.querySelector('.new-session-composer') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav').length`)).toBe(0)
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector(${JSON.stringify(container + " .session-row")}) !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`Promise.all([...document.querySelector('.overlay--sessions-sheet .overlay__surface').getAnimations()].map(animation => animation.finished))`)
        const geometry = await page.evaluate(`(() => { const overlay = document.querySelector('.overlay--sessions-sheet[open]'); const pane = overlay.querySelector('.pane'); const content = pane.getBoundingClientRect(); const style = getComputedStyle(pane); const search = pane.querySelector('input[placeholder="Search sessions"]').getBoundingClientRect(); const list = pane.querySelector('.session-list'); const body = overlay.querySelector('.overlay__body'); const main = document.querySelector('.workspace__scroll').getBoundingClientRect(); const empty = document.querySelector('.new-session-composer').getBoundingClientRect(); return { innerLeft: content.left + parseFloat(style.paddingLeft), innerRight: content.right - parseFloat(style.paddingRight), searchLeft: search.left, searchRight: search.right, groups: pane.querySelectorAll('.session-list__group').length, selectorAbsent: !pane.querySelector('.workspace-select'), bodyOverflow: body.scrollWidth > body.clientWidth + 1, listOverflow: list.scrollWidth > list.clientWidth + 1, centered: Math.abs((empty.left + empty.right - main.left - main.right)/2) <= 1, pageOverflow: document.documentElement.scrollWidth > innerWidth } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, innerLeft: (decodeNumber)(record["innerLeft"]), innerRight: (decodeNumber)(record["innerRight"]), searchLeft: (decodeNumber)(record["searchLeft"]), searchRight: (decodeNumber)(record["searchRight"]), groups: (decodeNumber)(record["groups"]), selectorAbsent: (decodeBoolean)(record["selectorAbsent"]), bodyOverflow: (decodeBoolean)(record["bodyOverflow"]), listOverflow: (decodeBoolean)(record["listOverflow"]), centered: (decodeBoolean)(record["centered"]), pageOverflow: (decodeBoolean)(record["pageOverflow"]) } })
        expect(Math.abs(geometry.searchLeft - geometry.innerLeft)).toBeLessThanOrEqual(1)
        expect(Math.abs(geometry.searchRight - geometry.innerRight)).toBeLessThanOrEqual(1)
        expect(geometry.groups).toBeGreaterThan(0)
        expect(geometry.selectorAbsent).toBe(true)
        expect(geometry.bodyOverflow).toBe(false)
        expect(geometry.listOverflow).toBe(false)
        expect(geometry.centered).toBe(true)
        expect(geometry.pageOverflow).toBe(false)
        await Bun.write(new URL(`../../../.cache/tmp/sessions-no-selection-${theme}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps the detailed Office map wide and floor preferences available on phones through Session and draft rotation", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=office&theme=light`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.app--selected') !== null`); attempt += 1) await Bun.sleep(50)
      const layouts = [[390, 844, false, false], [1366, 650, false, true], [820, 1180, false, true], [1180, 820, false, true], [1440, 900, false, true], [1133, 744, true, true], [844, 390, true, false]] as const
      for (const [width, height, coarse, office] of layouts) {
        if (coarse) await page.setCoarsePointer(true)
        expect(await page.evaluate(`matchMedia('(pointer: coarse)').matches`)).toBe(coarse)
        await page.setViewport(width, height)
        for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.office-workspace') !== null`) !== office; attempt += 1) await Bun.sleep(50)
        const state = await page.evaluate(`(() => { const visible=(selector) => { const element=document.querySelector(selector), panel=element?.closest('.route-panel'); return Boolean(element?.getBoundingClientRect().width && panel && getComputedStyle(panel).contentVisibility !== 'hidden') }; return { switchVisible: Boolean(document.querySelector('.presentation-switch')?.getBoundingClientRect().width), officeVisible: visible('.office-workspace'), conversationVisible: visible('.conversation-pane'), session: document.querySelector('.top-bar__title')?.textContent?.trim() ?? '' } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, switchVisible: (decodeBoolean)(record["switchVisible"]), officeVisible: (decodeBoolean)(record["officeVisible"]), conversationVisible: (decodeBoolean)(record["conversationVisible"]), session: (decodeString)(record["session"]) } })
        expect(state.switchVisible).toBe(office)
        expect(state.officeVisible).toBe(office)
        expect(state.conversationVisible).toBe(!office)
        if (!office) expect(state.session).toBe("Stream remote output safely")
        else expect(await page.evaluate(`document.querySelector('.app--selected') !== null`)).toBe(true)
      }
      await page.setViewport(390, 844)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__input') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = 'Keep my rotation draft'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe("Keep my rotation draft")
      await page.setViewport(820, 1180)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.office-workspace') !== null`); attempt += 1) await Bun.sleep(50)
      await page.setViewport(390, 844)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.composer__input') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe("Keep my rotation draft")
      expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.trim() ?? ''`)).toBe("Stream remote output safely")
      const settings = await browser!.openPage()
      try {
        for (const [width, height, coarse, detailedMap] of layouts) {
          if (coarse) await settings.setCoarsePointer(true)
          expect(await settings.evaluate(`matchMedia('(pointer: coarse)').matches`)).toBe(coarse)
          await settings.setViewport(width, height)
          await settings.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&presentation=office#settings/office`)
          for (let attempt = 0; attempt < 40 && !await settings.evaluate(`document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Office'`); attempt += 1) await Bun.sleep(50)
          expect(await settings.evaluate(`document.querySelector('.settings__section[aria-labelledby="office-settings"]') !== null`)).toBe(true)
          expect(await settings.evaluate(`document.querySelector('[aria-labelledby="office-view-label"] [role="radio"][aria-checked="true"]')?.textContent.trim()`)).toBe("Office")
          expect(await settings.evaluate(`document.querySelector('.preferences__notice')?.textContent.includes('simplified Office floor') ?? false`)).toBe(!detailedMap)
        }
      } finally { await settings.close() }
    } finally { await page.close() }
  }, 45_000)

  test("follows another workspace's running Session from the cross-workspace strip into the Sessions sheet on desktop and phone", async () => {
    for (const width of [1440, 390]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=session-list-${width === 390 ? 390 : 1440}`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`window.remoteStatus && document.querySelector('.sessions-page__title')`); attempt += 1) await Bun.sleep(50)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.sessions-page__cross-workspace-item') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`window.remoteStatus(['ses_fixture', 'ses_telemetry'], [])`)
        for (let attempt = 0; attempt < 160 && await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`) !== 4; attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`)).toBe(4)
        await page.evaluate(`[...document.querySelectorAll('.sessions-page__cross-workspace-item')].find(button => button.textContent.includes('Telemetry Event'))?.click()`)
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.app--conversation.app--selected') !== null`); attempt += 1) await Bun.sleep(50)
        await openSheet(page)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-list__group') !== null`); attempt += 1) await Bun.sleep(50)
        const panelSelector = ".overlay--sessions-sheet .pane"
        const result = await page.evaluate(`(() => { const panel = document.querySelector(${JSON.stringify(panelSelector)}); const rows = [...panel.querySelectorAll('.session-row')]; return { heading: ${activeGroupHeading(panelSelector)}, selector: Boolean(panel.querySelector('.workspace-select .custom-select__trigger')), rows: rows.map(row => row.querySelector('.session-row__name')?.textContent.trim() ?? ''), active: panel.querySelector('.session-row--active .session-row__name')?.textContent.trim() ?? '', firstRunning: Boolean(rows[0]?.querySelector('.session-row__signal[data-signal="running"]')) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, heading: (decodeString)(record["heading"]), selector: (decodeBoolean)(record["selector"]), rows: (decodeArray(decodeString))(record["rows"]), active: (decodeString)(record["active"]), firstRunning: (decodeBoolean)(record["firstRunning"]) } })
        expect(result.heading).toContain("telemetry-daemon")
        expect(result.selector).toBe(false)
        expect(result.rows).toContain("Telemetry Event Buffer Flush Daemon")
        expect(result.active).toBe("Telemetry Event Buffer Flush Daemon")
        expect(result.firstRunning).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("pins the top bar above scrolling Conversation and Office content with Team in the status footer and the view switch only in Office", async () => {
    for (const [width, height] of [[1440, 900], [820, 1180]] as const) {
      const page = await fixture("view=chat&team=two", width, "Stream remote output safely", undefined, height)
      try {
        await page.evaluate(`(() => {
          document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove();
          const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden';
        })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.top-bar__switcher') !== null && document.querySelector('.transcript-message') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); scroll.scrollTop = 0; })()`)
        const layout = (target = page) => target.evaluate(`(() => {
          const bar = document.querySelector('.top-bar'); const scroll = document.querySelector('.workspace__scroll');
          const team = [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0);
          return { combined: bar !== null && bar.querySelector('.top-bar__switcher') !== null && bar.querySelector('[aria-label="Open Team"]') === null && team?.closest('.status-footer, .composer-toolbar') != null,
            switcher: Boolean(bar?.querySelector('.presentation-switch')),
            top: bar?.getBoundingClientRect().top ?? -1, bottom: bar?.getBoundingClientRect().bottom ?? -1,
            scrollTop: scroll.scrollTop, scrollBoxTop: scroll.getBoundingClientRect().top,
            firstRowTop: document.querySelector('.top-bar__switcher')?.getBoundingClientRect().top ?? -1 };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, combined: (decodeBoolean)(record["combined"]), switcher: (decodeBoolean)(record["switcher"]), top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), scrollTop: (decodeNumber)(record["scrollTop"]), scrollBoxTop: (decodeNumber)(record["scrollBoxTop"]), firstRowTop: (decodeNumber)(record["firstRowTop"]) } })
        const initial = await layout()
        expect(initial.combined).toBe(true)
        expect(initial.switcher).toBe(false)
        expect(initial.bottom).toBeLessThanOrEqual(initial.scrollBoxTop + 1)
        expect(initial.firstRowTop).toBeGreaterThanOrEqual(initial.top - 1)
        expect(initial.firstRowTop).toBeLessThan(initial.bottom)
        const transcriptRow = await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); const row = document.querySelector('.transcript-message'); scroll.scrollTop = Math.max(1, row.getBoundingClientRect().top - scroll.getBoundingClientRect().top - 4); return { scrollTop: scroll.scrollTop, top: row.getBoundingClientRect().top }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrollTop: (decodeNumber)(record["scrollTop"]), top: (decodeNumber)(record["top"]) } })
        expect(transcriptRow.scrollTop).toBeGreaterThan(0)
        expect(transcriptRow.top).toBeGreaterThanOrEqual(initial.bottom)
        await Bun.write(new URL(`../../../.cache/tmp/pinned-bar-conversation-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        await page.evaluate(`(() => { document.querySelector('.conversation-pane').style.minHeight = '1900px'; const scroll = document.querySelector('.workspace__scroll'); scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); scroll.scrollTop = scroll.scrollHeight; })()`)
        const conversation = await layout()
        expect(conversation.scrollTop).toBeGreaterThan(200)
        expect(Math.abs(conversation.top - initial.top)).toBeLessThanOrEqual(1)
        expect(Math.abs(conversation.firstRowTop - initial.firstRowTop)).toBeLessThanOrEqual(1)
        const jump = '.conversation-jump-slot .transcript-navigation__controls [aria-label="Jump to top"]'
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector(${JSON.stringify(jump)}) !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector(${JSON.stringify(jump)}) !== null`)).toBe(true)
        await page.evaluate(`document.querySelector(${JSON.stringify(jump)})?.click()`)
        for (let attempt = 0; attempt < 80 && (await layout()).scrollTop > 8; attempt += 1) await Bun.sleep(20)
        expect((await layout()).scrollTop).toBeLessThanOrEqual(8)
        const officePage = await fixture("view=chat&team=two&presentation=office", width, "Stream remote output safely", undefined, height)
        try {
          await officePage.evaluate(`(() => {
            document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove();
            const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden';
          })()`)
          for (let attempt = 0; attempt < 80 && !await officePage.evaluate(`document.querySelector('.office-workspace canvas') !== null`); attempt += 1) await Bun.sleep(50)
          expect(await officePage.evaluate(`document.querySelector('.office-workspace canvas') !== null`)).toBe(true)
          const officeInitial = await layout(officePage)
          expect(officeInitial.combined).toBe(true)
          expect(officeInitial.switcher).toBe(true)
          await officePage.evaluate(`document.querySelector('.office-workspace').style.minHeight = '1900px'`)
          const officeRow = await officePage.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); const row = document.querySelector('.office-workspace__canvas'); scroll.scrollTop = Math.max(1, row.getBoundingClientRect().top - scroll.getBoundingClientRect().top - 4); return { scrollTop: scroll.scrollTop, top: row.getBoundingClientRect().top }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrollTop: (decodeNumber)(record["scrollTop"]), top: (decodeNumber)(record["top"]) } })
          expect(officeRow.scrollTop).toBeGreaterThan(0)
          expect(officeRow.top).toBeGreaterThanOrEqual(officeInitial.bottom)
          await officePage.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); scroll.scrollTop = scroll.scrollHeight; })()`)
          const office = await layout(officePage)
          expect(office.scrollTop).toBeGreaterThan(200)
          expect(Math.abs(office.top - officeInitial.top)).toBeLessThanOrEqual(1)
          expect(office.combined).toBe(true)
          expect(office.switcher).toBe(true)
          await Bun.write(new URL(`../../../.cache/tmp/pinned-bar-office-${width}x${height}.png`, import.meta.url), Buffer.from(await officePage.screenshot(), "base64"))
          await officePage.evaluate(`document.querySelector('.presentation-switch [role="radio"]:last-child')?.focus()`)
          await officePage.pressKey("Home", "Home", 36)
          for (let attempt = 0; attempt < 40 && !await officePage.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`); attempt += 1) await Bun.sleep(50)
          expect(await officePage.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`)).toBe(true)
        } finally { await officePage.close() }
      } finally { await page.close() }
    }
  }, 60_000)

  test("aligns the Office view switch indicator and returns to Conversation without moving the top bar or the footer Team row", async () => {
    for (const width of [1440, 820]) {
      const page = await fixture("view=chat&presentation=office", width, "Stream remote output safely")
      try {
        const measure = () => page.evaluate(`(() => { const switcher=document.querySelector('.presentation-switch'), selected=switcher.querySelector('[aria-checked="true"]'), indicator=switcher.querySelector('.presentation-switch__indicator'), team=[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0), bar=document.querySelector('.top-bar__switcher'); const r=indicator?.getBoundingClientRect(), s=selected.getBoundingClientRect(); return { left:r?.left ?? -1, width:r?.width ?? 0, target:s.left, targetWidth:s.width, selected:selected.textContent.trim(), duration:indicator ? getComputedStyle(indicator).transitionDuration : '0s', property:indicator ? getComputedStyle(indicator).transitionProperty : '', teamTop:team.getBoundingClientRect().top, barLeft:bar.getBoundingClientRect().left, teamDuration:getComputedStyle(team).transitionDuration } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), width: (decodeNumber)(record["width"]), target: (decodeNumber)(record["target"]), targetWidth: (decodeNumber)(record["targetWidth"]), selected: (decodeString)(record["selected"]), duration: (decodeString)(record["duration"]), property: (decodeString)(record["property"]), teamTop: (decodeNumber)(record["teamTop"]), barLeft: (decodeNumber)(record["barLeft"]), teamDuration: (decodeString)(record["teamDuration"]) } })
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.presentation-switch [aria-checked="true"]') !== null`); attempt += 1) await Bun.sleep(50)
        for (let attempt = 0; attempt < 20; attempt += 1) { const current = await measure(); if (Math.abs(current.left - current.target) <= 1 && Math.abs(current.width - current.targetWidth) <= 1) break; await Bun.sleep(20) }
        const office = await measure()
        expect(office.selected).toBe("Office")
        expect(Math.abs(office.left - office.target)).toBeLessThanOrEqual(1)
        expect(Math.abs(office.width - office.targetWidth)).toBeLessThanOrEqual(1)
        expect(office.duration).not.toBe("0s")
        expect(office.property).toContain("transform")
        expect(office.teamDuration).not.toBe("0s")
        await Bun.write(new URL(`../../../.cache/tmp/presentation-switch-${width}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        await page.setReducedMotion(true)
        const reduced = await measure()
        expect(reduced.duration).toBe("0s")
        expect(reduced.teamDuration).toBe("0s")
        await page.evaluate(`document.querySelector('.presentation-switch [role="radio"]:first-child')?.click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`)).toBe(true)
        expect(Math.abs(await page.evaluate(`document.querySelector('.top-bar__switcher').getBoundingClientRect().left`, decodeNumber) - office.barLeft)).toBeLessThanOrEqual(1)
        expect(Math.abs(await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0).getBoundingClientRect().top`, decodeNumber) - office.teamTop)).toBeLessThanOrEqual(1)
        await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0)?.click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0)?.getAttribute('aria-expanded') === 'true'`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0)?.getAttribute('aria-expanded')`)).toBe("true")
      } finally { await page.close() }
    }
  }, 30_000)

  test("replaces the phone Team bar with one status footer Team control and its activity description while Office stays hidden", async () => {
    for (const width of [320, 390, 430]) {
      const page = await fixture("view=chat&team=two", width, "Stream remote output safely", undefined, 844)
      try {
        await page.setCoarsePointer(true)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.transcript-message') !== null && [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0) !== undefined`); attempt += 1) await Bun.sleep(50)
        const state = () => page.evaluate(`(() => {
          const team = [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0), header = document.querySelector('.top-bar').getBoundingClientRect(), footer = team?.closest('.status-footer, .composer-toolbar')?.getBoundingClientRect()
          const rect = team?.getBoundingClientRect()
          return { bar: document.querySelector('.top-bar__switcher .top-bar__title') !== null, office: document.querySelector('.presentation-switch') !== null, team: team !== null,
            width: rect?.width ?? 0, height: rect?.height ?? 0, count: '', description: team?.getAttribute('aria-description') ?? null,
            single: [...document.querySelectorAll('[aria-label="Open Team"]')].filter(control => control.getClientRects().length > 0).length === 1,
            inFooter: !!rect && !!footer && rect.top >= footer.top - 1 && rect.bottom <= footer.bottom + 1 && rect.left >= footer.left && rect.right <= footer.right && rect.bottom <= innerHeight,
            scrollTop: document.querySelector('.workspace__scroll').scrollTop, headerBottom: header.bottom, scrollBoxTop: document.querySelector('.workspace__scroll').getBoundingClientRect().top,
            overflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bar: (decodeBoolean)(record["bar"]), office: (decodeBoolean)(record["office"]), team: (decodeBoolean)(record["team"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), count: (decodeString)(record["count"]), description: (decodeNullable(decodeString))(record["description"]), single: (decodeBoolean)(record["single"]), inFooter: (decodeBoolean)(record["inFooter"]), scrollTop: (decodeNumber)(record["scrollTop"]), headerBottom: (decodeNumber)(record["headerBottom"]), scrollBoxTop: (decodeNumber)(record["scrollBoxTop"]), overflow: (decodeBoolean)(record["overflow"]) } })
        const initial = await state()
        expect(initial).toMatchObject({ bar: true, office: false, team: true, single: true, inFooter: true, overflow: false })
        expect(initial.width).toBeGreaterThanOrEqual(44)
        expect(initial.height).toBeGreaterThanOrEqual(44)
        expect(initial.description).toBe("Activity · Active direct subagents: 2 · Running shells: 1")
        expect(await page.evaluate(`(() => { const bar = document.querySelector('.top-bar').getBoundingClientRect(); return bar.bottom <= ${initial.scrollBoxTop} + 1 && document.querySelector('.top-bar .top-bar__switcher .top-bar__title') !== null && bar.height > 0 && document.querySelector('.top-bar [aria-label="Open Team"]') === null })()`)).toBe(true)
        await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); document.querySelector('.conversation-pane').style.minHeight = '1900px'; scroll.scrollTop = scroll.scrollHeight })()`)
        const scrolled = await state()
        expect(scrolled.scrollTop).toBeGreaterThan(0)
        expect(scrolled.headerBottom).toBeCloseTo(initial.headerBottom, 0)
        expect(scrolled.inFooter).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("bounds Suggestions by the visual viewport above the composer without covering it at every width and with a keyboard-sized viewport", async () => {
    for (const [width, height] of [[320, 640], [390, 844], [430, 932], [844, 390], [768, 1024], [1440, 900]] as const) for (const theme of ["dark", "light"] as const) {
      const page = await fixture("view=chat", width, "Stream remote output safely", theme, height)
      try {
        const coarse = width < 768 || height < 600
        if (coarse) await page.setCoarsePointer(true)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__mount textarea') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`(() => { const field = document.querySelector('.mini-composer__mount textarea'); field.focus(); field.value = '/'; field.setSelectionRange(1, 1); field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__suggestions [role="option"]') !== null`); attempt += 1) await Bun.sleep(50)
        const measure = () => page.evaluate(`(async () => {
          await Promise.all(document.querySelector('.mini-composer__suggestions').getAnimations().map((animation) => animation.finished))
          const panel = document.querySelector('.mini-composer__suggestions').getBoundingClientRect(), field = document.querySelector('.mini-composer__mount textarea'), fieldRect = field.getBoundingClientRect()
          const close = document.querySelector('.mini-composer__suggestions-head button'), closeRect = close.getBoundingClientRect(), viewport = window.visualViewport, list = document.querySelector('.mini-composer__suggestions [role="listbox"]')
          return { top: panel.top, bottom: panel.bottom, left: panel.left, right: panel.right, height: panel.height, fieldTop: fieldRect.top, composerBottom: document.querySelector('.composer__row').getBoundingClientRect().bottom, viewport: viewport.height, offsetTop: viewport.offsetTop, regionTop: document.querySelector('.workspace__scroll').getBoundingClientRect().top,
            close: [closeRect.width, closeRect.height], closeHit: document.elementFromPoint((closeRect.left + closeRect.right) / 2, (closeRect.top + closeRect.bottom) / 2)?.outerHTML.slice(0, 160), closeVisible: closeRect.top >= panel.top - 1 && closeRect.bottom <= panel.bottom + 1 && close.contains(document.elementFromPoint((closeRect.left + closeRect.right) / 2, (closeRect.top + closeRect.bottom) / 2)),
            pillOverPanel: (() => { const control = document.querySelector('.transcript-navigation__controls'), pill = control?.getBoundingClientRect(); if (!pill || pill.width === 0) return false; const left = Math.max(pill.left, panel.left), right = Math.min(pill.right, panel.right), top = Math.max(pill.top, panel.top), bottom = Math.min(pill.bottom, panel.bottom); if (right <= left || bottom <= top) return false; return control.contains(document.elementFromPoint((left + right) / 2, (top + bottom) / 2)) })(),
            listScrolls: list.scrollHeight >= list.clientHeight, value: field.value, overflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), height: (decodeNumber)(record["height"]), fieldTop: (decodeNumber)(record["fieldTop"]), composerBottom: (decodeNumber)(record["composerBottom"]), viewport: (decodeNumber)(record["viewport"]), offsetTop: (decodeNumber)(record["offsetTop"]), regionTop: (decodeNumber)(record["regionTop"]), close: (decodeArray(decodeNumber))(record["close"]), closeVisible: (decodeBoolean)(record["closeVisible"]), pillOverPanel: (decodeBoolean)(record["pillOverPanel"]), listScrolls: (decodeBoolean)(record["listScrolls"]), value: (decodeString)(record["value"]), overflow: (decodeBoolean)(record["overflow"]) } })
        const check = (label: string, measured: Awaited<ReturnType<typeof measure>>) => {
          expect(measured.left, `${label} left`).toBeGreaterThanOrEqual(0)
          expect(measured.right, `${label} right`).toBeLessThanOrEqual(width + 1)
          expect(measured.bottom, `${label} above the field`).toBeLessThanOrEqual(measured.fieldTop + 1)
          expect(measured.height, `${label} bounded`).toBeLessThanOrEqual(Math.max(54, suggestionShare(width, measured.viewport)) + 1)
          expect(measured.top, `${label} inside the visual viewport`).toBeGreaterThanOrEqual(measured.offsetTop - 1)
          expect(measured.top, `${label} below the workspace toolbar`).toBeGreaterThanOrEqual(measured.regionTop - 1)
          expect(measured.composerBottom, `${label} composer stays visible`).toBeLessThanOrEqual(measured.viewport + measured.offsetTop + 1)
          expect(measured.close[1], `${label} Close height`).toBeGreaterThanOrEqual(coarse ? 44 : 36)
          expect(measured.close[0], `${label} Close width`).toBeGreaterThanOrEqual(coarse ? 44 : 36)
          expect(measured.closeVisible, `${label} Close reachable: ${JSON.stringify(measured)}`).toBe(true)
          expect(measured.pillOverPanel, `${label} suggestions paint above the jump control`).toBe(false)
          expect(measured.listScrolls, `${label} options scroll inside the panel`).toBe(true)
          expect(measured.value, `${label} draft`).toBe("/")
          expect(measured.overflow, `${label} page overflow`).toBe(false)
        }
        check(`${width}x${height} ${theme}`, await measure())
        if (width < 768 && height > 600) {
          await page.setViewport(width, 380)
          for (let attempt = 0; attempt < 40; attempt += 1) { const current = await measure(); if (current.viewport <= 380 && current.height <= Math.max(54, suggestionShare(width, current.viewport)) + 1) break; await Bun.sleep(50) }
          const keyboard = await measure()
          check(`${width}x380 ${theme} keyboard-sized`, keyboard)
          expect(keyboard.height).toBeLessThanOrEqual(Math.max(54, suggestionShare(width, 380)) + 1)
        }
        await Bun.write(new URL(`../../../.cache/tmp/suggestions-${width}x${height}-${theme}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      } finally { await page.close() }
    }
  }, 120_000)

  test("short conversation viewports move metadata once into the existing scroller without replacing controls or drafts", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await fixture("view=chat&deferred=1", 390, "Stream remote output safely", theme, 844)
      try {
        await page.setCoarsePointer(true)
        await page.evaluate(`document.fonts.ready`)
        await page.evaluate(`(() => {
          document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove();
          Object.assign(document.querySelector('.fixture').style, { height:'100dvh', minHeight:'0', overflow:'hidden' });
          const input = document.querySelector('.composer__input'); input.value = 'Keep this viewport draft'; input.dispatchEvent(new InputEvent('input', { bubbles:true })); input.focus();
          window.metadataOriginal = { input, autonomous:document.querySelector('.composer .session-status__autonomous-trigger'), goal:document.querySelector('.composer .session-status__goal-trigger') };
        })()`)
        const composerReads = () => page.evaluate(`window.requestLog.filter(request => request.operation === 'catalog.get' && !request.input?.commandsOnly).map(request => request.operation).sort()`, decodeArray(decodeString))
        const reads = await composerReads()
        expect(reads).toEqual(["catalog.get"])
        const placement = () => page.evaluate(`(() => {
          const mount = document.querySelector('.conversation-metadata'), composer = document.querySelector('.composer'), row = composer.querySelector('.composer__row').getBoundingClientRect();
          return { empty:mount !== null && mount.children.length === 0, emptyHeight:mount?.getBoundingClientRect().height ?? -1,
            primary:document.querySelectorAll('.session-status__autonomous-trigger,.session-status__goal-trigger').length,
            same:window.metadataOriginal.input === composer.querySelector('.composer__input') && window.metadataOriginal.autonomous === composer.querySelector('.session-status__autonomous-trigger') && window.metadataOriginal.goal === composer.querySelector('.session-status__goal-trigger'),
            focused:document.activeElement === window.metadataOriginal.input, draft:window.metadataOriginal.input.value,
            visible:row.top >= -1 && row.bottom <= innerHeight + 1 && row.left >= -1 && row.right <= innerWidth + 1,
            targets:[...composer.querySelectorAll('button')].filter(button => button.getBoundingClientRect().width > 0).every(button => button.getBoundingClientRect().height >= 44),
            scrollOwner:mount?.parentElement.classList.contains('workspace__scroll') === true && !['auto','scroll'].includes(getComputedStyle(mount).overflowY) };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, empty: (decodeBoolean)(record["empty"]), emptyHeight: (decodeNumber)(record["emptyHeight"]), primary: (decodeNumber)(record["primary"]), same: (decodeBoolean)(record["same"]), focused: (decodeBoolean)(record["focused"]), draft: (decodeString)(record["draft"]), visible: (decodeBoolean)(record["visible"]), targets: (decodeBoolean)(record["targets"]), scrollOwner: (decodeBoolean)(record["scrollOwner"]) } })
        expect(await placement()).toMatchObject({ empty:true, emptyHeight:0, primary:2, same:true, focused:true, draft:"Keep this viewport draft", visible:true, targets:true, scrollOwner:true })
        expect(await page.evaluate(`({ word: document.querySelector('.top-bar__activity')?.textContent?.trim() ?? '', tone: document.querySelector('.top-bar__activity')?.getAttribute('data-tone') ?? '', dot: document.querySelector('.top-bar__activity .top-bar__activity-dot') !== null })`)).toEqual({ word: "waiting", tone: "danger", dot: true })
        const composerStatus = await page.evaluate(`({
          approval: document.querySelector('.composer .session-status__autonomous-trigger')?.getAttribute('aria-label') ?? '',
          approvalWord: document.querySelector('.composer .session-status__autonomous-label')?.textContent?.trim() ?? '',
          execution: document.querySelector('.composer .session-status__execution-trigger')?.getAttribute('aria-label') ?? '',
        })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, approval: decodeString(record["approval"]), approvalWord: decodeString(record["approvalWord"]), execution: decodeString(record["execution"]) } })
        expect(composerStatus.approvalWord).toBe("Mixed")
        expect(composerStatus.approval).toContain("Permissions Auto")
        expect(composerStatus.approval).toContain("Guardrails Auto")
        expect(composerStatus.execution).toBe("Execution: Sandboxed")
        const checkCompanionDetails = async (label: string) => {
          await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0)?.focus()`)
          await page.pressKey("Enter", "Enter", 13, "\r")
          for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('#session-companion-panel:not([inert]) .session-status--metadata .session-status__active-goal') !== null`); attempt += 1) await Bun.sleep(25)
          expect(await page.evaluate(`(() => {
            const panel = document.querySelector('#session-companion-panel:not([inert])'), meta = panel?.querySelector('.session-status--metadata');
            return {
              metadata: document.querySelectorAll('.session-status--metadata').length,
              modes: document.querySelectorAll('.session-status__modes').length,
              goals: document.querySelectorAll('.session-status__active-goal').length,
              text: meta?.innerText ?? '',
            };
          })()`), `${label} companion status details`).toMatchObject({ metadata: 1, modes: 1, goals: 1 })
          const detailsText = await page.evaluate(`document.querySelector('#session-companion-panel .session-status--metadata')?.innerText ?? ''`, decodeString)
          expect(detailsText, `${label} excludes waiting copy`).not.toContain("Waiting for your decision")
          expect(detailsText, `${label} companion defer mode`).toContain("deferred")
          expect(detailsText, `${label} active goal`).toContain("Goal active")
          const scroller = await page.evaluate(`(() => {
            const panel = document.querySelector('#session-companion-panel');
            const host = [panel?.querySelector('.companion'), panel].find(node => node && ['auto','scroll'].includes(getComputedStyle(node).overflowY)) ?? panel;
            const rect = host.getBoundingClientRect();
            return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]) } })
          await page.wheel(scroller.x, scroller.y, 0, 400)
          await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
          for (const selector of [".session-status__mode-full", ".session-status__active-goal"]) {
            expect(await page.evaluate(`(() => {
              const panel = document.querySelector('#session-companion-panel');
              const host = [panel?.querySelector('.companion'), panel].find(node => node && ['auto','scroll'].includes(getComputedStyle(node).overflowY)) ?? panel;
              const node = panel.querySelector('.session-status--metadata ${selector}');
              node.scrollIntoView({ block:'center' });
              const range = document.createRange(); range.selectNodeContents(node); const frame = host.getBoundingClientRect();
              return [...range.getClientRects()].length > 0 && [...range.getClientRects()].every((_, index) => { host.scrollTop += range.getClientRects()[index].top - frame.top; const text = range.getClientRects()[index]; return text.top >= frame.top - 1 && text.bottom <= frame.bottom + 1 });
            })()`), `${label} scroll reaches ${selector}`).toBe(true)
          }
          await page.pressEscape()
          for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('#session-companion-panel:not([aria-hidden="true"])') !== null`); attempt += 1) await Bun.sleep(25)
          expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`), `${label} escape returns focus`).toBe("Open Team")
          await page.evaluate(`window.metadataOriginal.input.focus()`)
        }
        const inventoryReads = await page.evaluate(`window.requestLog.filter(request => request.operation === 'workspace.list').length`, decodeNumber)
        await page.evaluate(`window.remoteInvalidateSessions()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`window.requestLog.filter(request => request.operation === 'workspace.list').length > ${inventoryReads}`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`window.requestLog.filter(request => request.operation === 'workspace.list').length`)).toBeGreaterThan(inventoryReads)
        for (const [width, height] of [[320, 380], [390, 480], [844, 390], [390, 481], [390, 844], [320, 380]] as const) {
          await page.setViewport(width, height)
          await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
          expect(await placement(), `${theme} ${width}x${height}`).toMatchObject({ empty:true, emptyHeight:0, primary:2, same:true, focused:true, draft:"Keep this viewport draft", visible:true, targets:true, scrollOwner:true })
          if (width === 844) await checkCompanionDetails(`${theme} landscape`)
        }
        expect(await composerReads()).toEqual(reads)
        await checkCompanionDetails(`${theme} short phone`)
        await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__more:not([hidden])').focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__secondary[data-open="true"]') !== null`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__more')?.getAttribute('aria-expanded')`)).toBe("true")
        for (let step = 0; step < 8 && !await page.evaluate(`document.activeElement === document.querySelector('.workspace__main .session-status__goal-trigger')`); step += 1) await page.pressKey("ArrowDown", "ArrowDown", 40)
        expect(await page.evaluate(`document.activeElement === document.querySelector('.workspace__main .session-status__goal-trigger')`)).toBe(true)
        await page.pressKey("Enter", "Enter", 13, "\r")
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog[aria-label="Goal"]')?.open === true`); attempt += 1) await Bun.sleep(25)
        await page.evaluate(`window.metadataGoalDialog = document.querySelector('dialog[aria-label="Goal"]')`)
        await page.setViewport(390, 844)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        expect(await page.evaluate(`window.metadataGoalDialog === document.querySelector('dialog[aria-label="Goal"]') && window.metadataGoalDialog.open && window.metadataGoalDialog.contains(document.activeElement)`)).toBe(true)
        await page.pressEscape()
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`!window.metadataGoalDialog.isConnected`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__secondary[data-open="true"]') !== null && document.activeElement === document.querySelector('.workspace__main .session-status__goal-trigger')`)).toBe(true)
        await page.pressEscape()
        for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.workspace__main .composer-toolbar__secondary[data-open="true"]') !== null`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.activeElement === document.querySelector('.workspace__main .composer-toolbar__more') && document.activeElement?.getAttribute('aria-expanded') === 'false'`)).toBe(true)
        await page.evaluate(`(() => {
          window.metadataOriginal.input.focus(); window.metadataNativeViewport = window.visualViewport;
          const stub = Object.assign(new EventTarget(), { height:420, width:390, offsetTop:0, offsetLeft:0, scale:1, pageTop:0, pageLeft:0 });
          const add = stub.addEventListener.bind(stub), remove = stub.removeEventListener.bind(stub), listeners = new Map();
          stub.addEventListener = (type, listener, options) => { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type).add(listener); add(type, listener, options) };
          stub.removeEventListener = (type, listener, options) => { listeners.get(type)?.delete(listener); remove(type, listener, options) };
          stub.listenerCount = () => [...listeners.values()].reduce((sum, group) => sum + group.size, 0);
          window.metadataViewportStub = stub; Object.defineProperty(window, 'visualViewport', { configurable:true, value:stub }); window.dispatchEvent(new Event('resize'));
        })()`)
        expect(await placement()).toMatchObject({ empty:true, emptyHeight:0, primary:2, same:true, focused:true, draft:"Keep this viewport draft" })
        await page.evaluate(`window.metadataViewportStub.height = 700; window.metadataViewportStub.dispatchEvent(new Event('resize'))`)
        expect(await placement()).toMatchObject({ empty:true, emptyHeight:0, same:true, focused:true, draft:"Keep this viewport draft" })
        await page.evaluate(`Object.defineProperty(window, 'visualViewport', { configurable:true, value:window.metadataNativeViewport }); window.dispatchEvent(new Event('resize'))`)
        expect(await page.evaluate(`window.metadataViewportStub.listenerCount()`)).toBe(0)
        expect(await composerReads()).toEqual(reads)
        await page.setViewport(320, 380)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
        expect(await page.evaluate(`document.querySelector('.conversation-metadata').children.length === 0 && document.querySelector('.composer--collapsed') !== null`)).toBe(true)
        await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
        expect(await placement()).toMatchObject({ empty:true, emptyHeight:0, primary:2, focused:true, draft:"Keep this viewport draft" })
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/settings"]').click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.conversation-metadata').children.length === 0`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('.conversation-metadata').children.length === 0 && document.querySelector('.conversation-metadata').getBoundingClientRect().height === 0`)).toBe(true)
      } finally { await page.close() }
    }
  }, 45_000)

  test("follows a VisualViewport that shrinks and shifts while the layout viewport stays put (stubbed VisualViewport, not a real on-screen keyboard)", async () => {
    const page = await fixture("view=chat", 390, "Stream remote output safely", "dark", 844)
    try {
      await page.setCoarsePointer(true)
      await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden';
        const stub = Object.assign(new EventTarget(), { height: 420, width: 390, offsetTop: 300, offsetLeft: 0, scale: 1, pageTop: 300, pageLeft: 0 })
        Object.defineProperty(window, 'visualViewport', { configurable: true, value: stub }); window.viewportStub = stub })()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__mount textarea') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`(() => { const field = document.querySelector('.mini-composer__mount textarea'); field.focus(); field.value = '/'; field.setSelectionRange(1, 1); field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__suggestions [role="option"]') !== null`); attempt += 1) await Bun.sleep(50)
      const read = () => page.evaluate(`(async () => { await Promise.all(document.querySelector('.mini-composer__suggestions').getAnimations().map((animation) => animation.finished)); const panel = document.querySelector('.mini-composer__suggestions').getBoundingClientRect(); return { height: panel.height, top: panel.top, fieldTop: document.querySelector('.mini-composer__mount .mini-composer__input-wrap').getBoundingClientRect().top, layout: innerHeight } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), top: (decodeNumber)(record["top"]), fieldTop: (decodeNumber)(record["fieldTop"]), layout: (decodeNumber)(record["layout"]) } })
      const first = await read()
      expect(first.layout).toBe(844)
      expect(first.height).toBeLessThanOrEqual(Math.min(suggestionShare(390, 420), first.fieldTop - 300 - 8) + 1)
      expect(first.top).toBeGreaterThanOrEqual(300 - 1)
      await page.evaluate(`Object.assign(window.viewportStub, { height: 250, pageTop: 440, offsetTop: 440 }); window.viewportStub.dispatchEvent(new Event('resize'))`)
      for (let attempt = 0; attempt < 40 && (await read()).height > Math.min(suggestionShare(390, 250), (await read()).fieldTop - 440 - 8) + 1; attempt += 1) await Bun.sleep(25)
      const second = await read()
      expect(second.layout).toBe(844)
      expect(second.height).toBeLessThanOrEqual(Math.max(54, Math.min(suggestionShare(390, 250), second.fieldTop - 440 - 8)) + 1)
      expect(second.height).toBeLessThan(first.height)
      await page.evaluate(`Object.assign(window.viewportStub, { height: 150, pageTop: 640, offsetTop: 640 }); window.viewportStub.dispatchEvent(new Event('scroll'))`)
      const thirdBound = (current: Awaited<ReturnType<typeof read>>) => Math.max(54, Math.min(suggestionShare(390, 150), current.fieldTop - 640 - 8)) + 1
      for (let attempt = 0; attempt < 40 && (await read()).height > thirdBound(await read()); attempt += 1) await Bun.sleep(25)
      const third = await read()
      expect(third.height).toBeLessThanOrEqual(thirdBound(third))
      expect(third.height).toBeLessThan(second.height)
      expect(third.top).toBeGreaterThanOrEqual(640 - 1)
      expect(third.top + third.height).toBeLessThanOrEqual(third.fieldTop + 1)
      expect(await page.evaluate(`(() => { const close = document.querySelector('.mini-composer__suggestions-head button').getBoundingClientRect(), panel = document.querySelector('.mini-composer__suggestions').getBoundingClientRect(); return close.top >= panel.top - 1 && close.bottom <= panel.bottom + 1 && close.height >= 44 })()`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("an outside press dismisses Suggestions and leaves focus and the action with the pressed control", async () => {
    for (const [width, height, coarse] of [[1440, 900, false], [390, 844, true]] as const) {
      const page = await fixture("view=chat&team=two", width, "Stream remote output safely", "dark", height)
      try {
        if (coarse) await page.setCoarsePointer(true)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__mount textarea') !== null && [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0) !== undefined`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`(() => { const field = document.querySelector('.mini-composer__mount textarea'); field.focus(); field.value = '/'; field.setSelectionRange(1, 1); field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.mini-composer__suggestions [role="option"]') !== null`); attempt += 1) await Bun.sleep(50)
        const target = await page.evaluate(`(() => { const r = [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0).getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]) } })
        await page.mouse("mouseMoved", target.x, target.y)
        await page.mouse("mousePressed", target.x, target.y)
        await page.mouse("mouseReleased", target.x, target.y)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0).getAttribute('aria-expanded') === 'true'`); attempt += 1) await Bun.sleep(25)
        const after = await page.evaluate(`({ suggestions: document.querySelector('.mini-composer__suggestions') !== null, team: [...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0).getAttribute('aria-expanded'), draft: document.querySelector('.mini-composer__mount textarea').value, fieldFocused: document.activeElement === document.querySelector('.mini-composer__mount textarea') })`)
        expect(after, `${width}px`).toEqual({ suggestions: false, team: "true", draft: "/", fieldFocused: false })
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps the selected-subagent bar compact, labelled, and contained at every width in both themes", async () => {
    for (const [width, height] of [[320, 640], [390, 844], [820, 1180], [1440, 900]] as const) for (const theme of ["dark", "light"] as const) {
      const page = await fixture("view=chat&team=two", width, "Stream remote output safely", theme, height)
      try {
        const coarse = width < 768
        if (coarse) await page.setCoarsePointer(true)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0) !== undefined`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`[...document.querySelectorAll('.app-header__team[aria-label="Open Team"]')].find(control => control.getClientRects().length > 0).click()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').click()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Main session"]') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`Promise.all(document.getAnimations().filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => undefined)))`)
        const label = `${width}px ${theme}`
        const bar = await page.evaluate(`(() => {
          const bar = document.querySelector('.subagent-bar'), box = bar.getBoundingClientRect()
          const inside = [...bar.querySelectorAll('.subagent-bar__header > *, .subagent-bar__navigation button')].every((element) => { const rect = element.getBoundingClientRect(); return rect.left >= box.left - 1 && rect.right <= box.right + 1 })
          return {
            overflow: document.documentElement.scrollWidth > innerWidth, contained: inside,
            agent: bar.querySelector('.subagent-bar__agent')?.textContent?.trim() ?? '', status: bar.querySelector('.subagent-bar__status')?.textContent?.trim() ?? '', statusMark: bar.querySelector('.subagent-bar__status .subagent-bar__mark') !== null,
            navigation: [...bar.querySelectorAll('.subagent-bar__navigation button')].map((button) => { const rect = button.getBoundingClientRect(); return { name: button.getAttribute('aria-label'), width: rect.width, height: rect.height, icon: button.querySelector('svg') !== null, disabled: button.disabled } }),
            detailsMounted: bar.querySelector('.subagent-bar__details') !== null, height: box.height, mainHeight: document.querySelector('.workspace__main').getBoundingClientRect().height
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), contained: (decodeBoolean)(record["contained"]), agent: (decodeString)(record["agent"]), status: (decodeString)(record["status"]), statusMark: (decodeBoolean)(record["statusMark"]), navigation: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, name: (decodeNullable(decodeString))(record["name"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), icon: (decodeBoolean)(record["icon"]), disabled: (decodeBoolean)(record["disabled"]) } }))(record["navigation"]), detailsMounted: (decodeBoolean)(record["detailsMounted"]), height: (decodeNumber)(record["height"]), mainHeight: (decodeNumber)(record["mainHeight"]) } })
        expect(bar.overflow, `${label} page overflow`).toBe(false)
        expect(bar.contained, `${label} contents inside the bar`).toBe(true)
        expect(bar.agent.length, `${label} agent`).toBeGreaterThan(0)
        expect(bar.status.length, `${label} status word`).toBeGreaterThan(0)
        expect(bar.statusMark, `${label} status mark`).toBe(true)
        expect(bar.navigation.map((item) => item.name), `${label} controls`).toEqual(["Main session", "Previous subagent", "Next subagent", "Subagent details"])
        for (const item of bar.navigation) {
          expect(item.icon, `${label} ${item.name} icon`).toBe(true)
          expect(item.width, `${label} ${item.name} width`).toBeGreaterThanOrEqual(coarse ? 44 : 36)
          expect(item.height, `${label} ${item.name} height`).toBeGreaterThanOrEqual(coarse ? 44 : 36)
        }
        expect(bar.navigation[0]?.disabled, `${label} Main session stays enabled`).toBe(false)
        expect(bar.detailsMounted, `${label} details start unmounted`).toBe(false)
        expect(bar.height, `${label} compact height`).toBeLessThanOrEqual(bar.mainHeight * 0.4)
        await Bun.write(new URL(`../../../.cache/tmp/subagent-bar-${width}-${theme}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Subagent details"]').click()`)
        await page.evaluate(`Promise.all(document.querySelector('dialog[aria-label="Subagent details"]').getAnimations({ subtree: true }).map((animation) => animation.finished))`)
        const details = await page.evaluate(`(() => {
          const dialog = document.querySelector('dialog[aria-label="Subagent details"][open]')
          return { contained: [...dialog.querySelectorAll('.subagent-bar__metric, .subagent-bar__description, .subagent-bar__rollup')].every((element) => { const rect = element.getBoundingClientRect(); return rect.left >= 0 && rect.right <= innerWidth }), description: dialog.querySelector('.subagent-bar__description').textContent, metrics: [...dialog.querySelectorAll('.subagent-bar__metric')].map((metric) => metric.querySelector('dt').textContent.trim() + ':' + metric.querySelector('dd').textContent.trim()), rollup: dialog.querySelector('.subagent-bar__rollup').textContent, dockHeight: document.querySelector('.subagent-bar').getBoundingClientRect().height }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, contained: (decodeBoolean)(record["contained"]), description: (decodeString)(record["description"]), metrics: (decodeArray(decodeString))(record["metrics"]), rollup: (decodeString)(record["rollup"]), dockHeight: (decodeNumber)(record["dockHeight"]) } })
        expect(details.contained, `${label} details contained`).toBe(true)
        expect(details.description.length, `${label} task description`).toBeGreaterThan(0)
        expect(details.metrics.length, `${label} metric cells`).toBeGreaterThan(0)
        expect(details.metrics.every((metric) => /^(Model|Tokens \(inclusive\)|Step cache|Cost \(inclusive\)|Context):.+/.test(metric)), `${label} metric labels ${details.metrics.join("|")}`).toBe(true)
        expect(details.rollup, `${label} roll-up`).toContain("Rolls up to")
        expect(details.dockHeight, `${label} details do not consume transcript height`).toBeCloseTo(bar.height, 2)
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === 'Subagent details'`), `${label} focus returns`).toBe(true)
      } finally { await page.close() }
    }
  }, 120_000)

  test("pairs an icon with each Conversation and Office option in the Office view switch and returns to Conversation by keyboard", async () => {
    for (const [width, height] of [[820, 1180], [1024, 768], [1440, 900]] as const) for (const theme of ["dark", "light"] as const) {
      const page = await fixture("view=chat&presentation=office", width, "Stream remote output safely", theme, height)
      try {
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelectorAll('.presentation-switch [role="radio"]').length === 2`); attempt += 1) await Bun.sleep(50)
        // Office keeps the retained Conversation panel under content-visibility: hidden, and Chrome never resolves `finished` for animations in that skipped subtree, so wait on play state instead.
        await page.evaluate(`new Promise(resolve => { const settled = () => document.getAnimations().every(animation => animation.effect?.getComputedTiming().iterations === Infinity || animation.playState !== 'running'); const frame = () => settled() ? resolve(undefined) : requestAnimationFrame(frame); frame() })`)
        const label = `${width}px ${theme}`
        const initial = await page.evaluate(`(() => {
          const options = [...document.querySelectorAll('.presentation-switch [role="radio"]')], selected = document.querySelector('.presentation-switch [aria-checked="true"]'), indicator = document.querySelector('.presentation-switch__indicator')
          const a = selected.getBoundingClientRect(), b = indicator.getBoundingClientRect()
          return { options: options.map((option) => ({ text: option.textContent.trim(), icon: option.querySelector('svg') !== null, height: option.getBoundingClientRect().height, checked: option.getAttribute('aria-checked'), tab: option.tabIndex })), indicatorAligned: Math.abs(a.left - b.left) <= 2 && Math.abs(a.width - b.width) <= 2, overflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, options: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), icon: (decodeBoolean)(record["icon"]), height: (decodeNumber)(record["height"]), checked: (decodeNullable(decodeString))(record["checked"]), tab: (decodeNumber)(record["tab"]) } }))(record["options"]), indicatorAligned: (decodeBoolean)(record["indicatorAligned"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(initial.options.map((option) => option.text.replace(/\s+/g, " ")), label).toEqual(["Conversation", "Office"])
        for (const option of initial.options) {
          expect(option.icon, `${label} ${option.text} icon`).toBe(true)
          expect(option.height, `${label} ${option.text} height`).toBeGreaterThanOrEqual(44)
        }
        expect(initial.options.map((option) => option.checked), label).toEqual(["false", "true"])
        expect(initial.options.map((option) => option.tab), label).toEqual([-1, 0])
        expect(initial.indicatorAligned, `${label} selection indicator`).toBe(true)
        expect(initial.overflow, `${label} overflow`).toBe(false)
        await page.evaluate(`document.querySelector('.presentation-switch [aria-checked="true"]').focus()`)
        await page.pressKey("ArrowLeft", "ArrowLeft", 37)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('.conversation-pane') !== null && document.querySelector('.presentation-switch') === null`), `${label} arrow key returns to Conversation`).toBe(true)
      } finally { await page.close() }
    }
  }, 120_000)

  test("shows running roots before recent cross-workspace Sessions on desktop and phone", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await fixture(`scenario=session-list-${width}`, width, "Async Auth Token Revocation Migration")
      try {
        await page.setViewport(width, height)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.sessions-page__cross-workspace-item') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`window.remoteStatus(['ses_fixture', 'ses_telemetry'], [])`)
        for (let attempt = 0; attempt < 160 && await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`) !== 4; attempt += 1) await Bun.sleep(50)
        const canonical = await page.evaluate(`(window.providerAuthState?.().carouselSessions ?? []).map(row => ({ title: row.title, running: row.running === true, lastActive: row.running !== true && row.activeAt !== undefined }))`)
        expect(canonical).toEqual([
          { title: "Async Auth Token Revocation Migration", running: true, lastActive: false },
          { title: "Telemetry Event Buffer Flush Daemon", running: true, lastActive: false },
          { title: "Redis Cache Cluster Rebalancing Spec", running: false, lastActive: true },
          { title: "Postgres Partition Pruning Worker", running: false, lastActive: true },
        ])
        const cross = await page.evaluate(`[...document.querySelectorAll('.sessions-page__cross-workspace-item')].map(item => ({ title: item.querySelector('.sessions-page__cross-workspace-name')?.textContent?.trim() ?? '', running: item.getAttribute('aria-description') === 'Running' }))`)
        expect(cross).toEqual([
          { title: "Telemetry Event Buffer Flush Daemon", running: true },
          { title: "Redis Cache Cluster Rebalancing Spec", running: false },
          { title: "Postgres Partition Pruning Worker", running: false },
        ])
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        await Bun.write(new URL(`../../../.cache/tmp/running-recent-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps a main-idle root running when its subagent executes", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await fixture(`scenario=session-list-${width}&carouselFamily=1`, width, "Async Auth Token Revocation Migration")
      try {
        await page.setViewport(width, height)
        await page.evaluate(`window.remoteStatus(['ses_fixture', 'ses_telemetry', 'ses_postgres'], [])`)
        for (let attempt = 0; attempt < 160 && await page.evaluate(`(window.providerAuthState?.().carouselSessions ?? []).filter(row => row.running === true).length`) !== 3; attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(window.providerAuthState?.().carouselSessions ?? []).map(row => ({ title: row.title, running: row.running === true }))`)).toEqual([
          { title: "Async Auth Token Revocation Migration", running: true },
          { title: "Telemetry Event Buffer Flush Daemon", running: true },
          { title: "Postgres Partition Pruning Worker", running: true },
          { title: "Redis Cache Cluster Rebalancing Spec", running: false },
        ])
        expect(await page.evaluate(`[...document.querySelectorAll('.sessions-page__cross-workspace-item')].map(item => ({ title: item.querySelector('.sessions-page__cross-workspace-name')?.textContent?.trim() ?? '', running: item.getAttribute('aria-description') === 'Running' }))`)).toEqual([
          { title: "Telemetry Event Buffer Flush Daemon", running: true },
          { title: "Postgres Partition Pruning Worker", running: true },
          { title: "Redis Cache Cluster Rebalancing Spec", running: false },
        ])
      } finally { await page.close() }
    }
  }, 30_000)

  test("opens another Session from New session without leaving its composer in history", async () => {
    const newSessionComposerRetainedClosed = `[...document.querySelectorAll('.new-session-composer')].every((element) => { const panel = element.closest('.route-panel'); return panel?.inert === true && panel.getAttribute('aria-hidden') === 'true' && panel.getClientRects().length === 0 })`
    for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await fixture("view=chat", width, "Stream remote output safely", undefined, height)
      try {
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger')?.click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.route-panel:not([inert]) .new-session-composer') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`({ pathname: location.pathname, workspaceID: new URLSearchParams(location.search).get('workspace_id'), source: new URLSearchParams(location.search).get('source'), deviceID: new URLSearchParams(location.search).get('device_id') })`)).toEqual({ pathname: "/remote", workspaceID: null, source: null, deviceID: "dev_studio" })
        await openSheet(page)
        if (width === 390) {
          for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-row') !== null`); attempt += 1) await Bun.sleep(50)
          await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .session-row')].find(row => row.textContent.includes('Archived: release notes'))?.click()`)
        } else {
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]')?.click()`)
          for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.route-panel:not([inert]) .sessions-page') !== null`); attempt += 1) await Bun.sleep(50)
          await page.evaluate(`[...document.querySelectorAll('.sessions-table__row')].find(row => row.querySelector('.sessions-table__name')?.textContent.trim() === 'Archived: release notes')?.querySelector('.sessions-table__select')?.click()`)
        }
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes('Archived: release notes') ?? false`); attempt += 1) await Bun.sleep(50)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.activeElement === document.querySelector('.top-bar:not([inert]) .top-bar__switcher')`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.activeElement === document.querySelector('.top-bar:not([inert]) .top-bar__switcher')`)).toBe(true)
        expect(await page.evaluate(`(() => { const composer=document.querySelector('.new-session-composer'), panel=composer?.closest('.route-panel'), search=new URLSearchParams(location.search); return { pathname: location.pathname, sessionID: search.get('session_id'), deviceID: search.get('device_id'), closed: !composer || panel?.inert === true && panel?.getAttribute('aria-hidden') === 'true', title: document.querySelector('.top-bar__title')?.textContent?.trim() ?? '' } })()`)).toEqual({ pathname: "/remote/session", sessionID: "ses_archived", deviceID: "dev_studio", closed: true, title: "Archived: release notes" })
        for (let attempt = 0; attempt < 20 && !await page.evaluate(newSessionComposerRetainedClosed); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(newSessionComposerRetainedClosed)).toBe(true)
        await page.evaluate(`history.back()`)
        const backRoute = width === 1440
          ? `location.pathname === '/remote/sessions' && document.querySelector('.route-panel:not([inert]) .sessions-page') !== null`
          : `location.pathname === '/remote/session' && new URLSearchParams(location.search).get('session_id') === 'ses_fixture'`
        for (let attempt = 0; attempt < 40 && !await page.evaluate(backRoute); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`[...document.querySelectorAll('.new-session-composer')].every((element) => element.closest('[inert]') !== null)`)).toBe(true)
        for (let attempt = 0; attempt < 20 && !await page.evaluate(newSessionComposerRetainedClosed); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`${backRoute} && ${newSessionComposerRetainedClosed} && ${width === 1440 ? "document.querySelector('.route-panel:not([inert]) .new-session-composer') === null" : "document.querySelector('.top-bar__title')?.textContent?.includes('Stream remote output safely') === true"}`)).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("follows a deep-linked Session's workspace instead of the previously browsed workspace", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&session_id=ses_indexer&device_id=dev_studio`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes('Query batch indexer') ?? false`); attempt += 1) await Bun.sleep(50)
      await openSheet(page)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`${activeGroupHeading(".overlay--sessions-sheet .pane")}.includes('indexer') && document.querySelector('.overlay--sessions-sheet .session-row--active .session-row__name')?.textContent?.trim() === 'Query batch indexer'`); attempt += 1) await Bun.sleep(50)
      const state = await page.evaluate(`(() => ({ heading: ${activeGroupHeading(".overlay--sessions-sheet .pane")}.includes('indexer'), active: document.querySelector('.overlay--sessions-sheet .session-row--active .session-row__name')?.textContent?.trim() ?? '', selector: Boolean(document.querySelector('.overlay--sessions-sheet .workspace-select .custom-select__trigger')) }))()`)
      expect(state).toEqual({ heading: true, active: "Query batch indexer", selector: false })
    } finally { await page.close() }
  }, 30_000)

  test("highlights the root when a child Session is opened from a deep link", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&session_id=ses_child&device_id=dev_studio`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.top-bar__title') !== null`); attempt += 1) await Bun.sleep(50)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes('Child: fix flaky suite') ?? false`); attempt += 1) await Bun.sleep(50)
      await openSheet(page)
      const result = await page.evaluate(`(() => ({ heading: ${activeGroupHeading(".overlay--sessions-sheet .pane")}.includes('ycoding'), active: document.querySelector('.overlay--sessions-sheet .session-row--active .session-row__name')?.textContent?.trim() ?? '', dropdown: Boolean(document.querySelector('.overlay--sessions-sheet .workspace-select .custom-select__trigger')) }))()`)
      expect(result).toEqual({ heading: true, active: "Stream remote output safely", dropdown: false })
    } finally { await page.close() }
  }, 30_000)

  test("opens a newly created Session in another repository and follows its workspace in the Sessions sheet", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      await openSheet(page)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger:not(:disabled)') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.new-session-composer .mini-picker__trigger[aria-label="Repository"]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.new-session-composer .mini-picker__trigger[aria-label="Repository"]').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`[...document.querySelectorAll('.mini-picker__option')].some(option => option.textContent.includes('Other repository'))`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`[...document.querySelectorAll('.mini-picker__option')].find(option => option.textContent.includes('Other repository'))?.click()`)
      await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="New chat"]').click()`)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes('New session') ?? false`); attempt += 1) await Bun.sleep(50)
      await openSheet(page)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-row--active') !== null`); attempt += 1) await Bun.sleep(50)
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`${activeGroupHeading(".overlay--sessions-sheet .pane")}.includes('other')`); attempt += 1) await Bun.sleep(50)
      const result = await page.evaluate(`(() => ({ breadcrumb: document.querySelector('.top-bar__title')?.textContent?.trim() ?? '', heading: ${activeGroupHeading(".overlay--sessions-sheet .pane")}.includes('other'), active: document.querySelector('.overlay--sessions-sheet .session-row--active .session-row__name')?.textContent?.trim() ?? '' }))()`)
      expect(result).toEqual({ breadcrumb: "New session", heading: true, active: "New session" })
    } finally { await page.close() }
  }, 30_000)

  test("keeps workspace switching on the Sessions page at desktop and phone widths", async () => {
    for (const width of [1440, 390]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=session-list-${width === 390 ? 390 : 1440}`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.sessions-page__title') !== null`); attempt += 1) await Bun.sleep(50)
        await chooseWorkspace(page, "telemetry-daemon")
        for (let attempt = 0; attempt < 60 && await page.evaluate(`document.querySelector('.sessions-page__title')?.textContent?.trim() ?? ''`) !== "telemetry-daemon"; attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('.sessions-page__title')?.textContent?.trim() ?? ''`)).toBe("telemetry-daemon")
      } finally { await page.close() }
    }
  }, 30_000)
  test("keeps the selected Session and draft stable through a rendered reconnect and shows connection status while reconnecting", async () => {
    const page = await fixture("view=chat", 390, "Stream remote output safely")
    try {
      const initial = await page.evaluate(`(() => {
        const input = document.querySelector('.composer__input');
        input.value = 'Keep this unsent draft';
        input.dispatchEvent(new InputEvent('input', { bubbles: true }));
        const read = () => {
          return {
            status: document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? '',
            title: document.querySelector('.top-bar__title')?.textContent?.trim() ?? '',
            draft: document.querySelector('.composer__input')?.value ?? '',
            disabled: document.querySelector('button[aria-label="Send prompt"]')?.disabled ?? true,
          };
        };
        window.reconnectSamples = [read()];
        window.reconnectObserver = new MutationObserver(() => {
          const next = read();
          if (JSON.stringify(window.reconnectSamples.at(-1)) !== JSON.stringify(next)) window.reconnectSamples.push(next);
        });
        window.reconnectObserver.observe(document.querySelector('.app'), { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['class', 'disabled', 'aria-label'] });
        return read();
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), title: (decodeString)(record["title"]), draft: (decodeString)(record["draft"]), disabled: (decodeBoolean)(record["disabled"]) } })
      expect(initial).toMatchObject({ status: "Connected", title: "Stream remote output safely", draft: "Keep this unsent draft", disabled: false })

      await page.evaluate(`document.querySelector('.fixture__controls button:nth-child(2)')?.click()`)
      const drop = " · Last browser relay drop (1006): synthetic disconnect"
      expect(await page.evaluate(`window.reconnectSamples.at(-1)`)).toMatchObject({ status: `Connecting — Opening the relay connection.${drop}`, disabled: false })
      for (let attempt = 0; attempt < 30; attempt += 1) {
        if (await page.evaluate(`document.querySelector('.notice-strip')?.textContent?.includes('Reconnected.') ?? false`)) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`document.querySelector('.notice-strip')?.textContent ?? ''`)).toContain("Reconnected.")
      const samples = await page.evaluate(`(() => {
        window.reconnectObserver.disconnect();
        return window.reconnectSamples;
      })()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), title: (decodeString)(record["title"]), draft: (decodeString)(record["draft"]), disabled: (decodeBoolean)(record["disabled"]) } }))
      expect(samples.at(-1)).toMatchObject({ status: "Connected", title: initial.title, draft: initial.draft, disabled: false })
      expect(samples.some((sample) => sample.status.startsWith("Connecting"))).toBe(true)
      expect(samples.every((sample) => sample.title === initial.title && sample.draft === initial.draft && !sample.status.startsWith("Signed out"))).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(0)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("keeps unsent prompts with the Session where they were drafted", async () => {
    const page = await fixture("view=chat", 390, "Stream remote output safely")
    try {
      await page.evaluate(`(() => {
        const input = document.querySelector('.composer__input');
        input.value = 'Work only in Session A';
        input.dispatchEvent(new InputEvent('input', { bubbles: true }));
      })()`)
      await selectDrawerSession(page, 1)
      expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent ?? ''`)).toContain("Archived: release notes")
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe("")
      expect(await page.evaluate(`document.querySelector('[aria-label="Send prompt"]')?.disabled === true`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(0)
      await selectDrawerSession(page, 0)
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe("Work only in Session A")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("loads Unicode shell output through the rendered page controls", async () => {
    const page = await fixture("view=chat", 390, "bun test --verbose")
    const output = () => page.evaluate(`window.remoteShellOutputReport()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, command: (decodeString)(record["command"]), ...("output" in record ? { output: (decodeOptional(decodeString))(record["output"]) } : {}), buttons: (decodeArray(decodeString))(record["buttons"]) } }))
    const paged = async () => (await output()).find((row) => row.command === "bun test --verbose")
    const click = (label: string) => page.evaluate(`(() => {
      const row = [...document.querySelectorAll('.shell')].find(shell => shell.querySelector('.shell__header code')?.textContent === 'bun test --verbose');
      [...(row?.querySelectorAll('.transcript-shell-output button') ?? [])].find(button => button.textContent?.trim() === ${JSON.stringify(label)})?.click();
    })()`)
    try {
      const reads = () => page.evaluate(`window.requestLog.filter(entry => entry.operation === 'shell.output' && (entry.input.id === 'sh_paged' || entry.input.id === 'sh_error')).map(entry => entry.input.id)`, decodeArray(decodeString))
      await Bun.sleep(1_250)
      expect(await reads(), "completed commands do not fetch hidden pages on the next live poll").toEqual([])
      expect((await paged())?.buttons).toContain("Show more")
      await click("Show more")
      expect((await paged())?.output).toContain("line 30: compiled module 29.ts")
      expect((await paged())?.output).not.toContain("λ unicode")
      expect((await paged())?.buttons).toContain("Load more output")

      await click("Load more output")
      for (let attempt = 0; attempt < 30 && !(await paged())?.output?.includes("λ unicode"); attempt++) await Bun.sleep(50)
      expect((await paged())?.output).toContain("λ unicode · page two arrived from the device")
      expect((await paged())?.buttons).toContain("Load more output")

      await click("Load more output")
      for (let attempt = 0; attempt < 30 && !(await paged())?.output?.includes("final line"); attempt++) await Bun.sleep(50)
      expect((await paged())?.output).toContain("final line")
      expect((await paged())?.buttons).not.toContain("Load more output")
      expect(await reads()).toEqual(["sh_paged", "sh_paged"])
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("pages rendered Unicode shell output over the browser relay wire", async () => {
    const second = "λ unicode · page two arrived from the device\n"
    const third = "final line\n"
    const secondBytes = new TextEncoder().encode(second).length
    let firstBytes = 0
    const size = () => firstBytes + secondBytes + new TextEncoder().encode(third).length
    const relay = await startRelayDouble({
      handler: (request) => {
        if (request.operation !== "shell.output") return "default"
        if (request.input?.cursor === firstBytes) return { ok: true, value: { data: { output: second, cursor: firstBytes + secondBytes, size: size(), truncated: false } } }
        if (request.input?.cursor === firstBytes + secondBytes) return { ok: true, value: { data: { output: third, cursor: size(), size: size(), truncated: false } } }
        return "default"
      },
    })
    try {
      const page = await fixture(`view=chat&relay=${encodeURIComponent(relay.wsURL("dev_studio"))}`, 390, "bun test --verbose")
      const output = () => page.evaluate(`window.remoteShellOutputReport()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, command: (decodeString)(record["command"]), ...("output" in record ? { output: (decodeOptional(decodeString))(record["output"]) } : {}), buttons: (decodeArray(decodeString))(record["buttons"]) } }))
      const paged = async () => (await output()).find((row) => row.command === "bun test --verbose")
      const click = (label: string) => page.evaluate(`(() => {
        const row = [...document.querySelectorAll('.shell')].find(shell => shell.querySelector('.shell__header code')?.textContent === 'bun test --verbose');
        [...(row?.querySelectorAll('.transcript-shell-output button') ?? [])].find(button => button.textContent?.trim() === ${JSON.stringify(label)})?.click();
      })()`)
      try {
        await click("Show more")
        const first = (await paged())?.output ?? ""
        expect(first).toContain("line 30: compiled module 29.ts")
        firstBytes = new TextEncoder().encode(first).length
        expect(secondBytes).toBeGreaterThan(second.length)

        await click("Load more output")
        for (let attempt = 0; attempt < 30 && (await paged())?.output !== first + second; attempt++) await Bun.sleep(50)
        expect((await paged())?.output).toBe(first + second)
        await click("Load more output")
        for (let attempt = 0; attempt < 30 && (await paged())?.output !== first + second + third; attempt++) await Bun.sleep(50)
        expect((await paged())?.output).toBe(first + second + third)
        expect((await paged())?.buttons).not.toContain("Load more output")
        expect(relay.rejectedFrames).toEqual([])
        expect(relay.requests.filter((request) => request.operation === "shell.output" && request.input?.id === "sh_paged").map((request) => ({ operation: request.operation, sessionID: request.sessionID, input: request.input }))).toEqual([
          { operation: "shell.output", sessionID: "ses_fixture", input: { id: "sh_paged", cursor: firstBytes, limit: 65_536 } },
          { operation: "shell.output", sessionID: "ses_fixture", input: { id: "sh_paged", cursor: firstBytes + secondBytes, limit: 65_536 } },
        ])
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      } finally {
        await page.close()
      }
    } finally {
      await relay.stop()
    }
  }, 30_000)

  test("keeps an unknown prompt retry and notice with its owning Session", async () => {
    const page = await fixture("view=chat&promptOutcome=unknown", 390, "Stream remote output safely")
    await page.evaluate(`(() => {
      const input=document.querySelector('.composer__input');
      input.value='Work on A';
      input.dispatchEvent(new InputEvent('input',{bubbles:true}));
      document.querySelector('button[aria-label="Send prompt"]')?.click();
    })()`)
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (await page.evaluate(`document.querySelector('.composer__held-switch') !== null`)) break
      await Bun.sleep(50)
    }
    expect(await page.evaluate(`document.querySelectorAll('.composer__held-switch button').length`)).toBe(2)
    expect(await page.evaluate(`document.querySelector('.composer__held-switch .field__hint')?.textContent ?? ''`)).toContain("Outcome unknown")
    expect(await page.evaluate(`document.querySelector('.transcript-message__receipt[aria-label="Outcome unknown"]') !== null`)).toBe(true)
    await selectDrawerSession(page, 1)
    expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent ?? ''`)).toContain("Archived: release notes")
    expect(await page.evaluate(`document.querySelectorAll('.composer__held-switch').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelectorAll('.mutation-toast--unknown').length`)).toBe(0)
    await selectDrawerSession(page, 0)
    expect(await page.evaluate(`document.querySelectorAll('.composer__held-switch').length`)).toBe(1)
    expect(await page.evaluate(`document.querySelectorAll('.composer__held-switch button').length`)).toBe(2)
    expect(await page.evaluate(`document.querySelector('.composer__held-switch .field__hint')?.textContent ?? ''`)).toContain("Outcome unknown")
    expect(await page.evaluate(`window.remoteMutationReport().filter(request=>request.operation==='session.prompt').length`)).toBe(1)
    await page.close()
  }, 30_000)

  const submitPrompt = (text: string) => `(() => {
        const input=document.querySelector('.composer__input');
        input.focus();
        input.value=${JSON.stringify(text)};
        input.dispatchEvent(new InputEvent('input',{bubbles:true}));
        document.querySelector('button[aria-label="Send prompt"]')?.click();
      })()`

  for (const width of [390, 1440] as const) test(`all 553 offered models remain selectable in Session and new-session composers at ${width}px`, async () => {
    const page = await fixture("view=chat&largeCatalog=1", width, "Stream remote output safely")
    try {
      for (const creating of [false, true]) {
        if (creating) {
          await openSheet(page)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
          const repository = `.route-panel:not([inert]) .new-session-composer button[aria-label="Repository"]:not([disabled])`
          for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector(${JSON.stringify(repository)}) !== null`); attempt++) await Bun.sleep(25)
          await page.evaluate(`document.querySelector(${JSON.stringify(repository)}).click()`)
          await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(option => option.textContent.includes('Other repository')).click()`)
        }
        const root = creating ? ".new-session-composer" : ".mini-composer__mount"
        for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('${root} .model-control__trigger')?.disabled === false`); attempt++) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('${root} .model-control__trigger')?.disabled`)).toBe(false)
        if (!creating && width === 390) await page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
        const picker = !creating && width === 390 ? ".composer__selection-sheet" : root
        await page.evaluate(`document.querySelector('${picker} .model-control__trigger').click()`)
        expect(await page.evaluate(`document.querySelectorAll('.model-control__model:not([id$="-auto"])').length`)).toBe(553)
        expect(await page.evaluate(`document.querySelectorAll('.model-control__model[id$="-auto"]').length`)).toBeLessThanOrEqual(1)
        await page.evaluate(`(() => { const search=document.querySelector('[aria-label="Search models"]'); search.value='Catalog model 552'; search.dispatchEvent(new InputEvent('input',{bubbles:true})); })()`)
        expect(await page.evaluate(`document.querySelectorAll('.model-control__model').length`)).toBe(1)
        await page.evaluate(`document.querySelector('.model-control__model').click()`)
        expect(await page.evaluate(`document.querySelector('${root} .model-control__name').textContent`)).toBe("Catalog test/Catalog model 552")
        if (!creating && width === 390) {
          const chooser = `dialog[aria-label="Choose agent and model"]`
          for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('dialog.overlay--model-control') !== null`); attempt++) await Bun.sleep(25)
          await page.evaluate(`document.querySelector('${chooser} .overlay__close').click()`)
          for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('${chooser}') !== null`); attempt++) await Bun.sleep(25)
        }
      }
    } finally { await page.close() }
  }, 30_000)
  const cleanFixture = `(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`

  for (const width of [390, 1440] as const) test(`prompt acknowledgements never block the next draft or erase it at ${width}px`, async () => {
    const page = await fixture("view=chat&promptOutcome=hold", width, "Stream remote output safely")
    try {
      await page.evaluate(cleanFixture)
      await page.evaluate(submitPrompt("First delayed prompt"))
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__input').value === '' && !document.querySelector('.composer__input').disabled`); attempt++) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.composer__input').value === '' && !document.querySelector('.composer__input').disabled`)).toBe(true)
      expect(await page.evaluate(`document.activeElement === document.querySelector('.composer__input')`)).toBe(true)
      await page.evaluate(submitPrompt("Second delayed prompt"))
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__input').value === '' && document.body.innerText.includes('Second delayed prompt')`); attempt++) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.composer__input').value === '' && !document.querySelector('.composer__input').disabled && document.activeElement === document.querySelector('.composer__input')`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').map(request => request.input.text)`)).toEqual(["First delayed prompt"])
      await page.evaluate(`(() => { const input=document.querySelector('.composer__input'); input.focus(); input.value='Keep this newer draft'; input.dispatchEvent(new InputEvent('input',{bubbles:true})); window.remoteReleasePrompt('failed') })()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`, decodeNumber) < 2; attempt++) await Bun.sleep(25)
      const sent = await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').map(request => request.input)`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), text: (decodeString)(record["text"]) } }))
      expect(sent.map((item) => item.text)).toEqual(["First delayed prompt", "Second delayed prompt"])
      expect(new Set(sent.map((item) => item.id)).size).toBe(2)
      await page.evaluate(`window.remoteReleasePrompt('ok')`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__held-switch') !== null && document.querySelectorAll('.transcript-message__receipt[aria-label="Sending"]').length === 0`); attempt++) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.composer__input').value`)).toBe("Keep this newer draft")
      expect(await page.evaluate(`document.activeElement === document.querySelector('.composer__input')`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-message__receipt[aria-label="Sending"]').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelectorAll('.composer__held-switch').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-message__receipt[aria-label="Send failed"]').length`)).toBe(1)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(2)
    } finally { await page.close() }
  }, 30_000)

  for (const width of [390, 1440] as const) test(`a successful send raises no popup and keeps its inline receipt at ${width}px`, async () => {
    const page = await fixture("view=chat&promptOutcome=hold", width, "Stream remote output safely")
    try {
      await page.evaluate(cleanFixture)
      await page.evaluate(submitPrompt("Work on A"))
      for (let attempt = 0; attempt < 40 && await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`) === 0; attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelectorAll('.mutation-toast, .yc-toast').length`)).toBe(0)
      await page.evaluate(`window.remoteReleasePrompt('ok')`)
      await Bun.sleep(600)
      const state = await page.evaluate(`({ popups: document.querySelectorAll('.mutation-toast, .yc-toast').length, receipts: document.querySelectorAll('.transcript-message--user .transcript-message__receipt').length, text: document.body.innerText.includes('Work on A') })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, popups: (decodeNumber)(record["popups"]), receipts: (decodeNumber)(record["receipts"]), text: (decodeBoolean)(record["text"]) } })
      expect(state.popups).toBe(0)
      expect(state.receipts).toBeGreaterThan(0)
      expect(state.text).toBe(true)
      await Bun.sleep(1_500)
      expect(await page.evaluate(`document.querySelectorAll('.mutation-toast, .yc-toast').length`)).toBe(0)
    } finally { await page.close() }
  }, 30_000)

  for (const width of [390, 1440] as const) test(`an unknown or failed send raises one alert below the header that pauses on hover and focus, dismisses, expires, and keeps a safe retry at ${width}px`, async () => {
    const page = await fixture("view=chat&promptOutcome=unknown", width, "Stream remote output safely")
    try {
      await page.evaluate(cleanFixture)
      await page.evaluate(submitPrompt("Work on A"))
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__held-switch') !== null`); attempt += 1) await Bun.sleep(50)
      const placement = await page.evaluate(`(() => {
        const held = document.querySelector('.composer__held-switch'), box = held.getBoundingClientRect();
        const controls = [...document.querySelectorAll('.top-bar :is(a,button,input,select)')];
        return {
          role: held.querySelector('.field__hint')?.getAttribute('role') ?? null,
          belowHeader: box.top >= document.querySelector('.top-bar').getBoundingClientRect().bottom,
          covered: controls.filter((control) => { const other = control.getBoundingClientRect(); return other.width > 0 && box.left < other.right && box.right > other.left && box.top < other.bottom && box.bottom > other.top }).map((control) => control.getAttribute('aria-label') ?? control.textContent.trim()),
          text: held.textContent ?? ''
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, role: (decodeNullable(decodeString))(record["role"]), belowHeader: (decodeBoolean)(record["belowHeader"]), covered: (decodeArray(decodeString))(record["covered"]), text: (decodeString)(record["text"]) } })
      expect(placement).toMatchObject({ role: "status", belowHeader: true, covered: [] })
      expect(placement.text).toContain("Outcome unknown")
      expect(await page.evaluate(`document.querySelectorAll('.mutation-toast').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt[aria-label="Outcome unknown"]') !== null`)).toBe(true)
      const retryBefore = await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`, decodeNumber)
      expect(await page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].some(button => button.textContent.trim() === 'Retry prompt')`)).toBe(true)

      await Bun.sleep(500)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(retryBefore)

      await page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].find(button => button.textContent.trim() === 'Retry prompt').click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`, decodeNumber) < retryBefore + 1; attempt += 1) await Bun.sleep(50)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.composer__held-switch') !== null`); attempt += 1) await Bun.sleep(50)
      const ids = await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').map(request => request.input.id)`, decodeArray(decodeString))
      expect(ids.length).toBe(retryBefore + 1)
      expect(new Set(ids).size).toBe(1)

      await page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].find(button => button.textContent.trim() === 'Discard unsent Prompt').click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.composer__held-switch') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.composer__held-switch') === null`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(retryBefore + 1)
    } finally { await page.close() }
  }, 60_000)

  test("uses the SVG chevron primitive without polluting the Color scheme control name at compact and desktop widths", async () => {
    for (const width of [390, 1440] as const) {
      const page = await fixture("scenario=conversation-workspace-768", width, "Studio Mac")
      await openSheet(page)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/settings"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more > summary') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more:not([open]) > summary')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-label="Color scheme"]') !== null`); attempt += 1) await Bun.sleep(50)
      const state = await page.evaluate(`(() => {
        const trigger=document.querySelector('[aria-label="Color scheme"]');
        const icon=trigger?.querySelector('.custom-select__chevron');
        const label=trigger?.querySelector('.custom-select__value');
        const iconBox=icon?.getBoundingClientRect();
        const triggerBox=trigger?.getBoundingClientRect();
        const labelBox=label?.getBoundingClientRect();
        return {
          controlName:trigger?.getAttribute('aria-label') ?? '',
          glyph:icon?.textContent?.trim() === '⌄',
          path:icon?.querySelector('svg path') !== null,
          hidden:icon?.getAttribute('aria-hidden') ?? null,
          icon:{top:iconBox?.top ?? 0,bottom:iconBox?.bottom ?? 0,triggerTop:triggerBox?.top ?? 0,triggerBottom:triggerBox?.bottom ?? 0},
          label:{right:labelBox?.right ?? 0,iconLeft:iconBox?.left ?? 0,scrollWidth:label?.scrollWidth ?? 0,width:label?.clientWidth ?? 0},
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, controlName: (decodeString)(record["controlName"]), glyph: (decodeBoolean)(record["glyph"]), path: (decodeBoolean)(record["path"]), hidden: (decodeNullable(decodeString))(record["hidden"]), icon: ((value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), triggerTop: (decodeNumber)(record["triggerTop"]), triggerBottom: (decodeNumber)(record["triggerBottom"]) } })(record["icon"]), label: ((value: unknown) => { const record = decodeRecord(value); return { ...record, right: (decodeNumber)(record["right"]), iconLeft: (decodeNumber)(record["iconLeft"]), scrollWidth: (decodeNumber)(record["scrollWidth"]), width: (decodeNumber)(record["width"]) } })(record["label"]) } })
      expect(state.controlName).toBe("Color scheme")
      expect(state.glyph).toBe(false)
      expect(state.path).toBe(true)
      expect(state.hidden).toBe("true")
      expect(state.icon.top).toBeGreaterThanOrEqual(state.icon.triggerTop)
      expect(state.icon.bottom).toBeLessThanOrEqual(state.icon.triggerBottom)
      expect(state.label.right).toBeLessThanOrEqual(state.label.iconLeft)
      expect(state.label.scrollWidth).toBeGreaterThanOrEqual(state.label.width)
      await page.evaluate(`document.querySelector('[aria-label="Color scheme"]')?.focus()`)
      await page.pressKey("Enter", "Enter", 13)
      expect(await page.evaluate(`document.querySelector('[aria-label="Color scheme"]')?.getAttribute('aria-expanded') === 'true' && document.querySelector('[role="listbox"]') !== null`)).toBe(true)
      await page.pressEscape()
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === 'Color scheme'`)).toBe(true)
      await page.close()
    }
  }, 30_000)

  test("centers unavailable and empty-state stacks in the usable main column without overflow", async () => {
    for (const width of [2048, 1440, 768, 390] as const) {
      const page = await fixture("view=chat&account=unavailable&sessions=empty", width, "Remote access is not available")
      const state = await page.evaluate(`(() => {
        const main=document.querySelector('.workspace__main')?.getBoundingClientRect();
        const heading=document.querySelector('.workspace__main .device-notice')?.getBoundingClientRect();
        const actions=document.querySelector('.workspace__main .new-session-composer')?.getBoundingClientRect();
        return {
          headingCenter:(heading?.left ?? 0)+(heading?.width ?? 0)/2,
          actionsCenter:(actions?.left ?? 0)+(actions?.width ?? 0)/2,
          mainCenter:(main?.left ?? 0)+(main?.width ?? 0)/2,
          order:(heading?.bottom ?? Infinity) <= (actions?.top ?? -Infinity),
          emptyCards:document.querySelectorAll('.workspace__main .empty').length,
          overflow:document.documentElement.scrollWidth > document.documentElement.clientWidth,
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, headingCenter: (decodeNumber)(record["headingCenter"]), actionsCenter: (decodeNumber)(record["actionsCenter"]), mainCenter: (decodeNumber)(record["mainCenter"]), order: (decodeBoolean)(record["order"]), emptyCards: (decodeNumber)(record["emptyCards"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(Math.abs(state.headingCenter - state.mainCenter)).toBeLessThanOrEqual(1)
      expect(Math.abs(state.actionsCenter - state.mainCenter)).toBeLessThanOrEqual(1)
      expect(state.order).toBe(true)
      expect(state.emptyCards).toBe(0)
      expect(state.overflow).toBe(false)
      await page.close()
    }
  }, 30_000)

  test("marks the active route in the Sessions sheet navigation and follows keyboard activation", async () => {
    for (const [width, path, label] of [[1440, "/remote/sessions", "Sessions"], [390, "/remote/settings", "Settings"]] as const) {
      const page = await fixture(`view=${path.slice("/remote/".length)}&sessions=empty`, width, label)
      await openSheet(page)
      const active = await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet a[aria-current="page"]')].find(link => link.getBoundingClientRect().width > 0)?.textContent?.trim() ?? null`)
      expect(active).toBe(label)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/usage"]')?.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`location.pathname === '/remote/usage'`); attempt += 1) await Bun.sleep(25)
      expect(await page.evaluate(`location.pathname === '/remote/usage'`)).toBe(true)
      await page.close()
    }
  }, 30_000)

  test("keeps one vertical scroll owner and one aligned responsive content column", async () => {
    for (const width of [1440, 768, 390] as const) {
      const page = await fixture("view=settings#settings/appearance", width, "Appearance", undefined, 700)
      const state = await page.evaluate(`(() => {
        document.querySelector('.fixture__banner')?.remove();
        document.querySelector('.fixture__controls')?.remove();
        const fixture=document.querySelector('.fixture');
        if (fixture instanceof HTMLElement) { fixture.style.minHeight='0'; fixture.style.height='100dvh'; fixture.style.overflow='hidden'; }
        const elements=[document.scrollingElement,...document.querySelectorAll('.app,.workspace,.workspace__main,.workspace__scroll,.preferences__body')].filter(element=>element instanceof HTMLElement);
        const scrollOwners=elements.filter(element=>element.scrollHeight > element.clientHeight + 1 && ['auto','scroll'].includes(getComputedStyle(element).overflowY)).length;
        const surfaces=[...document.querySelectorAll('.settings__section, .preferences__group')].filter(element=>element instanceof HTMLElement&&element.getBoundingClientRect().width>0).slice(0,5).map(element=>{const box=element.getBoundingClientRect();return {left:box.left,right:box.right}});
        const scroll=document.querySelector('.preferences__body');
        if (scroll instanceof HTMLElement) scroll.scrollTop=scroll.scrollHeight;
        const final=[...document.querySelectorAll('.preferences__body button')].at(-1)?.getBoundingClientRect();
        const scrollBox=scroll?.getBoundingClientRect();
        return {
          scrollOwners,
          documentScrollable:document.documentElement.scrollHeight > document.documentElement.clientHeight + 1 && ['auto','scroll'].includes(getComputedStyle(document.documentElement).overflowY),
          documentHeights:[document.documentElement.scrollHeight,document.documentElement.clientHeight],
          edges:surfaces,
          overflow:document.documentElement.scrollWidth > document.documentElement.clientWidth,
          finalControlReachable:(final?.bottom ?? Infinity) <= (scrollBox?.bottom ?? -Infinity),
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrollOwners: (decodeNumber)(record["scrollOwners"]), documentScrollable: (decodeBoolean)(record["documentScrollable"]), documentHeights: (decodeArray(decodeNumber))(record["documentHeights"]), edges: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } }))(record["edges"]), overflow: (decodeBoolean)(record["overflow"]), finalControlReachable: (decodeBoolean)(record["finalControlReachable"]) } })
      expect(state.scrollOwners).toBe(1)
      expect(state.documentScrollable, JSON.stringify(state)).toBe(false)
      expect(state.edges.length).toBeGreaterThan(1)
      expect(state.edges.every((edge) => Math.abs(edge.left - state.edges[0]!.left) <= 1 && Math.abs(edge.right - state.edges[0]!.right) <= 1)).toBe(true)
      expect(state.overflow).toBe(false)
      expect(state.finalControlReachable).toBe(true)
      await page.close()
    }
  }, 30_000)

  test("keeps the mobile Settings color scheme picker usable from the Sessions sheet navigation", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await fixture("scenario=conversation-workspace-390", 390, "Token expiry refactor", theme, 620)
      await openSheet(page)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/settings"]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more > summary') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more:not([open]) > summary')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-label="Color scheme"]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[aria-label="Color scheme"]')?.click()`)
      await page.evaluate(`Promise.all([...document.querySelector('.custom-select__dialog .overlay__surface')?.getAnimations() ?? []].map(animation => animation.finished))`)
      const state = await page.evaluate(`(() => {
        const box=document.querySelector('.custom-select__dialog .overlay__surface')?.getBoundingClientRect();
        return {
          resumeVisible:(() => { const switcher = document.querySelector('.top-bar__switcher'); const box = switcher?.getBoundingClientRect(); return switcher instanceof HTMLElement && box.width >= 44 && box.height >= 36 && getComputedStyle(switcher).visibility !== 'hidden' })(),
          sheet:{top:box?.top ?? 0,bottom:box?.bottom ?? 0},
          options:[...document.querySelectorAll('.custom-select__option')].map(option=>({label:option.querySelector('.custom-select__option-body')?.textContent.trim() ?? '',height:option.getBoundingClientRect().height})),
          overflow:document.documentElement.scrollWidth > innerWidth,
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, resumeVisible: (decodeBoolean)(record["resumeVisible"]), sheet: ((value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]) } })(record["sheet"]), options: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, label: (decodeString)(record["label"]), height: (decodeNumber)(record["height"]) } }))(record["options"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(state.resumeVisible).toBe(true)
      expect(state.sheet.bottom).toBeCloseTo(620, 0)
      expect(state.sheet.top).toBeLessThan(state.sheet.bottom)
      expect(state.options.map((option) => option.label)).toEqual(["Default", "One Dark", "One Dark Pro", "High contrast"])
      expect(state.options.every((option) => option.height >= 44)).toBe(true)
      expect(state.overflow).toBe(false)
      const schemeValue = `document.querySelector('[aria-label="Color scheme"] .custom-select__value')?.textContent?.trim() ?? ''`
      const before = await page.evaluate(schemeValue)
      const target = await page.evaluate(`document.querySelector('.custom-select__option[aria-selected="false"] .custom-select__option-body')?.textContent.trim() ?? ''`)
      await page.evaluate(`document.querySelector('.custom-select__option[aria-selected="false"]')?.click()`)
      expect(await page.evaluate(schemeValue)).toBe(before)
      await page.evaluate(`document.querySelector('.custom-select__confirm')?.click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(schemeValue) === before; attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(schemeValue)).toBe(target)
      expect(target).not.toBe(before)
      expect(await page.evaluate(`(() => { const dialog = document.querySelector('.custom-select__dialog'); return dialog === null || (!dialog.open && dialog.inert) })()`)).toBe(true)
      for (let attempt = 0; attempt < 20 && await page.evaluate(`document.querySelector('.custom-select__dialog') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.custom-select__dialog') === null`)).toBe(true)
      await page.close()
    }
  }, 30_000)

  test("keeps the mobile composer compact and sizes dense controls for the active pointer", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await fixture("scenario=conversation-tool-terminal-output-390", 390, "Run sanity checks on worker threads.", theme, 620)
      await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
      const state = await page.evaluate(`(() => {
        const composer=document.querySelector('.composer');
        const root=getComputedStyle(document.documentElement), hit=parseFloat(root.getPropertyValue('--yc-hit-min')), space=parseFloat(root.getPropertyValue('--yc-space-1')), border=parseFloat(root.getPropertyValue('--yc-border-width'));
        const dock=composer.querySelector('.composer__dock').getBoundingClientRect(), summary=composer.querySelector('.composer__summary'), input=composer.querySelector('.composer__input').getBoundingClientRect(), actions=composer.querySelector('.composer-toolbar').getBoundingClientRect(), transcript=document.querySelector('.workspace__scroll').getBoundingClientRect();
        return {
          height:composer?.getBoundingClientRect().height ?? 0,
          budget:4*hit+4*space+2*border,hit,space,
          rows:[dock.height,input.height,actions.height],
          ordered:dock.bottom<=input.top && input.bottom<=actions.top,
          summaryNamed:!!summary.querySelector('.composer__mobile-trigger')?.getAttribute('aria-label') && ['.session-status__autonomous-trigger','.session-status__goal-trigger'].every(selector=>!!composer.querySelector(selector)?.getAttribute('aria-label')),
          transcriptVisible:Math.min(transcript.bottom, composer.getBoundingClientRect().top)-transcript.top>=2*hit && transcript.top>=0 && composer.getBoundingClientRect().bottom<=innerHeight,
          input:composer?.querySelector('.composer__input')?.getBoundingClientRect().height ?? 0,
          mobileTrigger:composer.querySelector('.composer-toolbar__more')?.getBoundingClientRect().height ?? 0,
          actions:[...composer.querySelectorAll('button')].filter(button=>button.checkVisibility({checkVisibilityCSS:true})).map(button=>({label:button.getAttribute('aria-label') ?? button.textContent.trim(),height:button.getBoundingClientRect().height})),
          messages:document.querySelectorAll('.transcript > .transcript-navigation__item > .transcript-message').length,
          overflow:document.documentElement.scrollWidth > innerWidth,
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), budget: (decodeNumber)(record["budget"]), hit: (decodeNumber)(record["hit"]), space: (decodeNumber)(record["space"]), rows: (decodeArray(decodeNumber))(record["rows"]), ordered: (decodeBoolean)(record["ordered"]), summaryNamed: (decodeBoolean)(record["summaryNamed"]), transcriptVisible: (decodeBoolean)(record["transcriptVisible"]), input: (decodeNumber)(record["input"]), mobileTrigger: (decodeNumber)(record["mobileTrigger"]), actions: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, label: (decodeString)(record["label"]), height: (decodeNumber)(record["height"]) } }))(record["actions"]), messages: (decodeNumber)(record["messages"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(state.height).toBeLessThanOrEqual(state.budget)
      expect(state.rows[0]).toBeLessThanOrEqual(state.hit)
      expect(state.rows[1]).toBeLessThanOrEqual(state.hit)
      expect(state.rows[2]).toBeLessThanOrEqual(state.hit + state.space)
      expect(state.ordered).toBe(true)
      expect(state.summaryNamed).toBe(true)
      expect(state.transcriptVisible).toBe(true)
      expect(state.input).toBeGreaterThanOrEqual(44)
      expect(state.mobileTrigger).toBeGreaterThanOrEqual(44)
      expect(state.actions.map((action) => action.label)).toContain("Send prompt")
      expect(state.actions.every((action) => action.height >= 36), JSON.stringify(state.actions)).toBe(true)
      expect(state.messages).toBe(2)
      expect(state.overflow).toBe(false)
      await page.setCoarsePointer(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.composer button')].filter(button => button.checkVisibility({checkVisibilityCSS:true})).every(button => button.getBoundingClientRect().height >= 44)`)).toBe(true)
      await page.evaluate(`(() => { const field = document.querySelector('.composer__input'); field.value = 'Keep this phone draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      await page.evaluate(`document.querySelector('.composer__delivery-toggle')?.click()`)
      expect(await page.evaluate(`document.querySelector('.composer__delivery-toggle')?.getAttribute('aria-pressed') ?? null`)).toBe("true")
      expect(await page.evaluate(`document.querySelector('.composer__input').value`)).toBe("Keep this phone draft")
      await page.close()
    }
  }, 30_000)

  test("keeps remote scenarios usable at 320, 390, 768, and 1440px in both themes", async () => {
    for (const width of [320, 390, 768, 1440] as const) {
      for (const theme of ["dark", "light"] as const) {
        const workspace = await fixture("scenario=conversation-workspace-390", width, "Token expiry refactor", theme, 901)
        const workspaceState = await workspace.evaluate(`(() => ({
          overflow:document.documentElement.scrollWidth > innerWidth,
          headerPickerAbsent:document.querySelector('.top-bar [aria-label="Machine"]') === null,
          statusVisible:(document.querySelector('.top-bar .remote-connection')?.getBoundingClientRect().width ?? 0) > 0,
          tabs:document.querySelectorAll('.bottom-nav, .activity-bar').length,
        }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), headerPickerAbsent: (decodeBoolean)(record["headerPickerAbsent"]), statusVisible: (decodeBoolean)(record["statusVisible"]), tabs: (decodeNumber)(record["tabs"]) } })
        expect(workspaceState.overflow).toBe(false)
        expect(workspaceState.headerPickerAbsent && workspaceState.statusVisible).toBe(true)
        expect(workspaceState.tabs).toBe(0)
        expect(await workspace.evaluate(`document.documentElement.dataset.theme`)).toBe(theme)
        await workspace.close()

        const conversation = await fixture("scenario=conversation-tool-terminal-output-390", width, "Run sanity checks on worker threads.", theme, 901)
        const conversationState = await conversation.evaluate(`(() => ({
          overflow:document.documentElement.scrollWidth > innerWidth,
          messages:document.querySelectorAll('.transcript > .transcript-navigation__item > .transcript-message').length,
          input:document.querySelector('.composer__input')?.getBoundingClientRect().height ?? 0,
          inputWidth:document.querySelector('.composer__input')?.getBoundingClientRect().width ?? 0,
          send:document.querySelector('[aria-label="Send prompt"]')?.getBoundingClientRect().height ?? 0,
        }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), messages: (decodeNumber)(record["messages"]), input: (decodeNumber)(record["input"]), inputWidth: (decodeNumber)(record["inputWidth"]), send: (decodeNumber)(record["send"]) } })
        expect(conversationState.overflow).toBe(false)
        expect(conversationState.messages).toBe(2)
        expect(conversationState.input).toBeGreaterThanOrEqual(44)
        expect(conversationState.send).toBeGreaterThanOrEqual(36)
        if (width < 480) expect(conversationState.inputWidth, `${width}px composer input`).toBeGreaterThanOrEqual(96)
        expect(await conversation.evaluate(`document.documentElement.dataset.theme`)).toBe(theme)
        await conversation.close()
      }
    }
  }, 60_000)

  test("pins the composer to a stubbed keyboard on phone and tablet without a navigation band", async () => {
    for (const [width, height, offsetTop, keyboardHeight] of [[390, 844, 0, 420], [820, 1180, 40, 700]] as const) {
      const page = await fixture("scenario=conversation-tool-terminal-output-390", width, "Run sanity checks on worker threads.", undefined, height)
      try {
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
        const visualBottom = offsetTop + keyboardHeight
        await page.evaluate(`(() => {
          const stub = Object.assign(new EventTarget(), { height: ${keyboardHeight}, width: ${width}, offsetTop: ${offsetTop}, offsetLeft: 0, scale: 1, pageTop: ${offsetTop}, pageLeft: 0 })
          Object.defineProperty(window, 'visualViewport', { configurable: true, value: stub })
          window.viewportStub = stub
          window.dispatchEvent(new Event('resize'))
        })()`)
        const open = await page.evaluate(`(() => {
          const app = document.querySelector('.app')
          const composer = document.querySelector('.composer-resident:not([inert]) .composer, .mini-composer__mount .composer')
          return { keyboard: app?.hasAttribute('data-keyboard-open') === true, inset: app?.style.getPropertyValue('--yc-keyboard-inset') ?? '', nav: document.querySelectorAll('.bottom-nav').length === 0 ? 'none' : 'present', composerBottom: composer?.getBoundingClientRect().bottom ?? -1, appHeight: app?.getBoundingClientRect().height ?? -1, appBlock: app ? getComputedStyle(app).blockSize : '' }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, keyboard: (decodeBoolean)(record["keyboard"]), inset: (decodeString)(record["inset"]), nav: (decodeString)(record["nav"]), composerBottom: (decodeNumber)(record["composerBottom"]), appHeight: (decodeNumber)(record["appHeight"]), appBlock: (decodeString)(record["appBlock"]) } })
        expect(open.keyboard, JSON.stringify({ width, open })).toBe(true)
        expect(open.inset, JSON.stringify({ width, open })).toBe(`${height - offsetTop - keyboardHeight}px`)
        expect(open.nav, JSON.stringify({ width, open })).toBe("none")
        expect(Math.abs(open.composerBottom - visualBottom), JSON.stringify({ width, open, visualBottom })).toBeLessThanOrEqual(2)
        expect(open.appHeight, JSON.stringify({ width, open })).toBeGreaterThan(keyboardHeight + 80)
        await page.evaluate(`(() => { Object.assign(window.viewportStub, { height: ${height}, offsetTop: 0, pageTop: 0 }); window.dispatchEvent(new Event('resize')) })()`)
        const closed = await page.evaluate(`(() => { const app = document.querySelector('.app'); return { keyboard: app?.hasAttribute('data-keyboard-open') === true, inset: app?.style.getPropertyValue('--yc-keyboard-inset') ?? '' } })()`)
        expect(closed, JSON.stringify({ width, closed })).toEqual({ keyboard: false, inset: "0px" })
      } finally { await page.close() }
    }
    const desktop = await fixture("scenario=conversation-tool-terminal-output-390", 1440, "Run sanity checks on worker threads.", undefined, 900)
    try {
      await desktop.evaluate(`(() => {
        const stub = Object.assign(new EventTarget(), { height: 400, width: 1440, offsetTop: 0, offsetLeft: 0, scale: 1, pageTop: 0, pageLeft: 0 })
        Object.defineProperty(window, 'visualViewport', { configurable: true, value: stub })
        window.dispatchEvent(new Event('resize'))
      })()`)
      expect(await desktop.evaluate(`document.querySelector('.app')?.hasAttribute('data-keyboard-open') === true`)).toBe(false)
    } finally { await desktop.close() }
  }, 40_000)
})

function labelAsymmetry(selector: string) {
  return `(() => { const pill = document.querySelector(${JSON.stringify(selector)}), walker = document.createTreeWalker(pill, NodeFilter.SHOW_TEXT), boxes = []; for (let node = walker.nextNode(); node; node = walker.nextNode()) { if (!node.textContent.trim() || getComputedStyle(node.parentElement).visibility === 'hidden') continue; const range = document.createRange(); range.selectNodeContents(node); boxes.push(range.getBoundingClientRect()) } const box = pill.getBoundingClientRect(), left = Math.min(...boxes.map(glyphs => glyphs.left)), right = Math.max(...boxes.map(glyphs => glyphs.right)); return Math.abs((left - box.left) - (box.right - right)) })()`
}

async function openSettingsMore(page: Awaited<ReturnType<typeof fixture>>, summary: string): Promise<void> {
  const details = `[...document.querySelectorAll('.route-panel--active details.preferences__more, .route-panel:not([inert]) details.preferences__more')].find(node => node.querySelector('summary')?.textContent?.trim() === ${JSON.stringify(summary)})`
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`${details} !== undefined`, Boolean); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`(() => { const node = ${details}; if (node && !node.open) node.querySelector('summary').click() })()`)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`(${details}?.open === true && ${details}.children.length > 1)`, Boolean); attempt += 1) await Bun.sleep(50)
}

async function openDiagnostics(page: Awaited<ReturnType<typeof fixture>>): Promise<void> {
  const toggle = `document.querySelector('.route-panel:not([inert]) button[role="switch"][aria-label="Show connection details"]')`
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`${toggle} !== null`, Boolean); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`(() => { const node = ${toggle}; if (node?.getAttribute('aria-checked') === 'false') node.click() })()`)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('#latency-report') !== null`, Boolean); attempt += 1) await Bun.sleep(50)
}

async function fixture(query: string, width: number, expected: string, theme?: "dark" | "light", height = 1366) {
  const page = await requireBrowser().openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (await page.evaluate(`document.body.innerText.includes(${JSON.stringify(expected)})`)) {
      if (theme !== undefined) await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
      return page
    }
    await Bun.sleep(100)
  }
  await page.close()
  throw new Error(`${query} at ${width}px did not settle`)
}

function activeGroupHeading(root: string) {
  return `(() => { let heading = ''; for (const item of [...document.querySelectorAll(${JSON.stringify(`${root} .session-list > .session-list__row`)})].sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index))) { if (item.classList.contains('session-list__group')) heading = item.textContent.trim(); else if (item.querySelector('.session-row--active')) return heading } return '' })()`
}

async function openSheet(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>) {
  for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.top-bar__switcher') !== null`); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet') !== null`); attempt += 1) await Bun.sleep(50)
}

function requireBrowser() {
  if (!browser) throw new Error("Browser was not initialized")
  return browser
}

async function ready(): Promise<boolean> {
  try {
    return (await fetch(`http://127.0.0.1:${port}/verify/remote.html`)).ok
  } catch {
    return false
  }
}

// below 768px a suggestions panel may use 75% of the visual viewport; from 768px, 40% of it or 360px.
function suggestionShare(width: number, viewport: number) {
  return width < 768 ? viewport * 0.75 : Math.min(360, viewport * 0.4)
}

async function selectDrawerSession(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, index: number) {
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet[open] .session-row').length > ${index}`); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet[open] .session-row')[${index}]?.click()`)
  for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open]') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
}
