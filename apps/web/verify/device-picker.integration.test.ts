import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4391
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60; attempt += 1) {
    const ready = await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)
    if (ready) {
      browser = await launchBrowser(browserPath, 390, 844)
      const warm = await browser.openPage()
      await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings`)
      for (let waited = 0; waited < 600 && !await warm.evaluate(`document.querySelector('.route-panel--active > .preferences') !== null`, decodeBoolean); waited += 1) await Bun.sleep(50)
      await warm.close()
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Vite did not start the machine picker fixture")
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

type VerifyPage = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

async function openSettingsMore(page: VerifyPage, summary: string): Promise<void> {
  const details = `[...document.querySelectorAll('.route-panel--active details.preferences__more, .route-panel:not([inert]) details.preferences__more')].find(node => node.querySelector('summary')?.textContent?.trim() === ${JSON.stringify(summary)})`
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`${details} !== undefined`, Boolean); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`(() => { const node = ${details}; if (node && !node.open) node.querySelector('summary').click() })()`)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`(${details}?.open === true && ${details}.children.length > 1)`, Boolean); attempt += 1) await Bun.sleep(50)
}

async function openMachineSettings(page: VerifyPage): Promise<void> {
  const settingsActive = `document.querySelector('.route-panel--active > .preferences') !== null`
  for (let attempt = 0; attempt < 40 && !await page.evaluate(settingsActive, decodeBoolean); attempt += 1) await Bun.sleep(50)
  if (!await page.evaluate(settingsActive, decodeBoolean)) throw new Error("Settings view did not mount")
  if (await page.evaluate(`document.querySelector('.route-panel--active [aria-labelledby="machine-settings"]') !== null`, decodeBoolean)) return
  const needsList = await page.evaluate(`(() => {
    const prefs = document.querySelector('.route-panel--active > .preferences')
    const back = prefs?.querySelector('.preferences__back')
    return Boolean(prefs && !prefs.classList.contains('preferences--list') && back && back.getClientRects().length > 0)
  })()`, decodeBoolean)
  if (needsList) {
    await page.evaluate(`document.querySelector('.route-panel--active .preferences__back').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.route-panel--active > .preferences.preferences--list') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
  }
  const machineButton = `[...document.querySelectorAll('.route-panel--active .preferences__rail nav button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')`
  const machineButtonVisible = `(() => { const btn = ${machineButton}; return Boolean(btn && btn.getClientRects().length > 0) })()`
  for (let attempt = 0; attempt < 40 && !await page.evaluate(machineButtonVisible, decodeBoolean); attempt += 1) await Bun.sleep(50)
  if (!await page.evaluate(machineButtonVisible, decodeBoolean)) throw new Error("Machine & pairing navigation button did not become visible")
  await page.evaluate(`${machineButton}.click()`)
  for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.route-panel--active select[aria-label="Active machine"]') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
  if (!await page.evaluate(`document.querySelector('.route-panel--active select[aria-label="Active machine"]')?.getClientRects().length > 0`, decodeBoolean)) throw new Error("Active machine switcher is not visible on Machine & pairing")
  await openSettingsMore(page, "Machine names, safety details and monitoring")
  for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.route-panel--active [aria-labelledby="machine-settings"]') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
  if (!await page.evaluate(`document.querySelector('.route-panel--active [aria-labelledby="machine-settings"]') !== null`, decodeBoolean)) throw new Error("Machine & pairing section did not mount")
}

describe("machine settings row", () => {
  test("keeps offline and unenrolled machine states nonselectable without hiding recovery actions", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    for (const [mode, placeholder] of [["offline", "No machines online"], ["none", "No machine enrolled"]] as const) {
      const page = await browser.openPage()
      try {
        await page.setViewport(390, 844)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&devices=${mode}`)
        await openMachineSettings(page)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__item, [aria-labelledby="machine-settings"] .machine-row__empty') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(() => { const section = document.querySelector('[aria-labelledby="machine-settings"]'); return { selectable: [...section.querySelectorAll('.machine-row__connect')].filter(button => !button.disabled).length, text: section.querySelector('.machine-row__empty, .machine-row__note')?.textContent?.trim() ?? '' } })()`)).toEqual({ selectable: 0, text: placeholder === "No machines online" ? "No machines online." : placeholder })
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&devices=${mode}`)
        const expectedAlert = mode === "offline"
          ? "The machine for this Session is offline. Reconnect that machine to open its Session."
          : "The machine for this Session is unavailable to this account."
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[role="alert"]')?.textContent?.trim() === ${JSON.stringify(expectedAlert)}`); attempt += 1) await Bun.sleep(50)
        const conversationText = await page.evaluate(`document.body.innerText`, decodeString)
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open] .destinations [aria-current="page"]') !== null`); attempt += 1) await Bun.sleep(50)
        const state = await page.evaluate(`({ pathname: location.pathname, search: location.search, activeView: document.querySelector('.overlay--sessions-sheet .destinations [aria-current="page"] .destinations__label')?.textContent?.trim() ?? '', alert: document.querySelector('[role="alert"]')?.textContent?.trim() ?? '', requests: window.remoteDeviceRequests })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, pathname: (decodeString)(record["pathname"]), search: (decodeString)(record["search"]), activeView: (decodeString)(record["activeView"]), alert: (decodeString)(record["alert"]), requests: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, deviceID: (decodeString)(record["deviceID"]), operation: (decodeString)(record["operation"]) } }))(record["requests"]) } })
        expect(state.pathname).toBe("/remote/session")
        expect(state.search).toContain("session_id=ses_fixture")
        expect(state.search).toContain("device_id=dev_studio")
        expect(state.activeView).toBe("Chat")
        expect(state.alert).toBe(expectedAlert)
        expect(state.requests).toEqual([])
        expect(conversationText).not.toContain("ycoding remote connect")
      } finally { await page.close() }
    }
  }, 30_000)

  test("a Session link opened while the machine is still listed offline opens the Session once the machine is listed online", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    const page = await browser.openPage()
    try {
      await page.setViewport(1280, 800)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&staleDevices=2`)
      const offline = "The machine for this Session is offline. Reconnect that machine to open its Session."
      for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector('[role="alert"]')?.textContent?.trim() === ${JSON.stringify(offline)}`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('[role="alert"]')?.textContent?.trim() ?? ''`, decodeString)).toBe(offline)
      for (let attempt = 0; attempt < 160 && !await page.evaluate(`document.querySelector('[role="alert"]') === null && document.querySelector('.composer__input') !== null`); attempt += 1) await Bun.sleep(100)
      expect(await page.evaluate(`document.querySelector('[role="alert"]')?.textContent?.trim() ?? ''`, decodeString)).toBe("")
      expect(await page.evaluate(`document.querySelector('.composer__input') !== null`, decodeBoolean)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("leaving a Session link that is listed offline stops its re-reads and returning restarts them from the first delay", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    const page = await browser.openPage()
    try {
      await page.setViewport(1280, 800)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&staleDevices=2`)
      const alertText = `document.querySelector('[role="alert"]')?.textContent?.trim() ?? ''`
      for (let attempt = 0; attempt < 100 && !(await page.evaluate(alertText, decodeString)).includes("is offline"); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open] .destinations') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a, .overlay--sessions-sheet .destinations button')].find(item => item.textContent.trim().startsWith('Settings')).click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`location.pathname !== '/remote/session'`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`location.pathname`, decodeString)).not.toBe("/remote/session")
      await Bun.sleep(7_000)
      await page.evaluate(`history.back()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`location.pathname === '/remote/session'`); attempt += 1) await Bun.sleep(50)
      for (let attempt = 0; attempt < 100 && !(await page.evaluate(alertText, decodeString)).includes("is offline"); attempt += 1) await Bun.sleep(20)
      expect(await page.evaluate(alertText, decodeString)).toContain("is offline")
      for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('[role="alert"]') === null && document.querySelector('.composer__input') !== null`); attempt += 1) await Bun.sleep(100)
      expect(await page.evaluate(`document.querySelector('.composer__input') !== null`, decodeBoolean)).toBe(true)
    } finally { await page.close() }
  }, 40_000)

  test("keeps offline and revoked machine notes beside the Settings row", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    for (const width of [1440, 390] as const) {
      const page = await browser.openPage()
      try {
        await page.setViewport(width, width === 390 ? 844 : 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=devices-enrollment-${width}`)
        await openMachineSettings(page)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__item') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__note')?.textContent?.trim() ?? ''`)).toBe("1 revoked machine is managed in Settings → Devices.")
        expect(await page.evaluate(`[...document.querySelectorAll('[aria-labelledby="machine-settings"] .machine-row__item')].map(item => item.querySelector('.machine-row__name').textContent + ':' + item.querySelector('.machine-row__state').textContent.trim() + ':' + item.querySelector('.machine-row__connect').disabled)`)).toEqual(["Studio Mac:Online:true", "Workstation-Box:Offline:true"])
      } finally { await page.close() }
    }
  }, 30_000)

  test("shows connection in the header and switches machines from Settings at each breakpoint", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    for (const [width, height] of [[1440, 900], [820, 1180], [390, 844]] as const) {
      const page = await browser.openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-${width === 1440 ? 1440 : 390}`)
        for (let attempt = 0; attempt < 120 && !await page.evaluate(`document.querySelector('.top-bar__end .remote-connection') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('.top-bar [aria-label="Machine"]') === null && document.querySelector('.top-bar__end .remote-connection') !== null`)).toBe(true)
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open] .destinations a[data-destination="settings"]') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet .destinations a[data-destination="settings"]').click()`)
        await openMachineSettings(page)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__item') !== null`); attempt += 1) await Bun.sleep(50)
        const current = `[...document.querySelectorAll('[aria-labelledby="machine-settings"] .machine-row__item[aria-current="true"] .machine-row__name')].map(name => name.textContent.trim()).join()`
        expect(await page.evaluate(current)).toBe("Studio Mac")
        await page.evaluate(`[...document.querySelectorAll('[aria-labelledby="machine-settings"] .machine-row__item')].find(item => item.querySelector('.machine-row__name').textContent === 'Dev Linux').querySelector('.machine-row__connect').click()`)
        const active = `document.querySelector('.route-panel--active select[aria-label="Active machine"]')?.selectedOptions[0]?.textContent?.trim() ?? ''`
        for (let attempt = 0; attempt < 40 && await page.evaluate(active) !== "Dev Linux"; attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(active)).toBe("Dev Linux")
        await openSettingsMore(page, "Machine names, safety details and monitoring")
        for (let attempt = 0; attempt < 40 && await page.evaluate(current) !== "Dev Linux"; attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(current)).toBe("Dev Linux")
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps long machine names on one line with ellipsis without viewport overflow", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    const longName = "build-agent-west-coast-production-07.example.internal"
    for (const width of [1440, 1280, 1024, 768, 390, 320]) {
      const page = await browser.openPage()
      try {
        await page.setViewport(width, 844)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&machineName=${encodeURIComponent(longName)}`)
        await openMachineSettings(page)
        for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__name') !== null`); attempt += 1) await Bun.sleep(50)
        const result = await page.evaluate(`(() => {
          const name = document.querySelector('[aria-labelledby="machine-settings"] .machine-row__name')
          const item = name.closest('.machine-row__item')
          const range = document.createRange(); range.selectNodeContents(name)
          const style = getComputedStyle(name)
          return { text: name.textContent, lines: new Set([...range.getClientRects()].map(rect => rect.top + ':' + rect.bottom)).size, truncated: name.scrollWidth > name.clientWidth && style.overflowX === 'hidden', whiteSpace: style.whiteSpace, textOverflow: style.textOverflow, title: name.getAttribute('data-tooltip'), itemRight: item.getBoundingClientRect().right - name.closest('.machine-row').getBoundingClientRect().left, documentOverflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), lines: (decodeNumber)(record["lines"]), truncated: (decodeBoolean)(record["truncated"]), whiteSpace: (decodeString)(record["whiteSpace"]), textOverflow: (decodeString)(record["textOverflow"]), title: (decodeNullable(decodeString))(record["title"]), itemRight: (decodeNumber)(record["itemRight"]), documentOverflow: (decodeBoolean)(record["documentOverflow"]) } })
        expect(result.text).toBe(longName)
        expect(result.title).toBe(longName)
        expect(result.whiteSpace).toBe("nowrap")
        expect(result.textOverflow).toBe("ellipsis")
        expect(result.lines).toBe(1)
        if (width < 768) expect(result.truncated).toBe(true)
        expect(result.documentOverflow).toBe(false)
      } finally { await page.close() }
    }
  }, 60_000)

  test("widens the Settings machine item to fit a typical machine hostname", async () => {
    if (!browser) throw new Error("Chrome was not initialized")
    for (const width of [1280, 1440]) {
      const page = await browser.openPage()
      try {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&machineName=${encodeURIComponent("Developer-MacBook-Pro.local")}`)
        await openMachineSettings(page)
        for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__name') !== null`); attempt += 1) await Bun.sleep(50)
        const result = await page.evaluate(`(() => {
          const name = document.querySelector('[aria-labelledby="machine-settings"] .machine-row__name')
          if (!name) throw new Error('Machine row did not render')
          return { fits: name.scrollWidth <= name.clientWidth, itemWidth: name.closest('.machine-row__item').getBoundingClientRect().width }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, fits: (decodeBoolean)(record["fits"]), itemWidth: (decodeNumber)(record["itemWidth"]) } })
        expect(result.fits).toBe(true)
        expect(result.itemWidth).toBeGreaterThan(240)
      } finally { await page.close() }
    }
  }, 30_000)
})
