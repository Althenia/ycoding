import { afterAll, beforeAll, describe, expect, test, setDefaultTimeout } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 5183
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

setDefaultTimeout(60_000)

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(browserPath, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Vite did not start the remote fixture")
}, 180_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 180_000)

async function until(page: Page, expression: string) {
  for (let attempt = 0; attempt < 750; attempt += 1) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(40)
  }
  throw new Error(`Page did not settle: ${expression}`)
}

async function openMore(page: Page) {
  await until(page, `!!document.querySelector('.route-panel--active details > summary, [data-pairing-card]')`)
  await page.evaluate(`document.querySelectorAll('.route-panel--active details:not([open]) > summary').forEach(summary => summary.click())`)
}

async function open(query: string, width: number, height: number) {
  if (!browser) throw new Error("Chrome was not initialized")
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  return page
}

describe("selected machine placement", () => {
  for (const [width, height] of [[1440, 900], [390, 844]] as const) {
    test(`Settings without a hash opens Appearance at ${width}px`, async () => {
      const page = await open("view=settings", width, height)
      try {
        await until(page, `document.querySelector('.preferences__heading h1')?.textContent === 'Appearance'`)
        expect(await page.evaluate(`document.querySelector('.preferences__rail [aria-current="page"]')?.textContent`)).toBe("Appearance")
        expect(await page.evaluate(`document.querySelector('#appearance-settings') !== null && document.querySelector('#machine-selected-name') === null`)).toBe(true)
      } finally { await page.close() }
    }, 30_000)

    test(`Settings → Machine names the selected machine at ${width}px`, async () => {
      const page = await open("view=settings&machines=distinct&machineName=Build%20Box#settings/machine", width, height)
      try {
        await openMore(page)
        await until(page, `document.getElementById('machine-selected-name') !== null`)
        expect(await page.evaluate(`(() => {
          const name = document.getElementById('machine-selected-name')
          return {
            label: document.getElementById('machine-selected-label').textContent.trim(),
            name: name.textContent.trim(),
            inMachineSection: name.closest('[aria-labelledby="machine-settings"]') !== null,
          }
        })()`)).toEqual({ label: "Selected machine", name: "Build Box", inMachineSection: true })
      } finally { await page.close() }
    })
  }

  test("the Sessions sheet drops the machine footer and keeps Settings one navigation step away", async () => {
    const page = await open("view=chat", 1440, 900)
    try {
      await until(page, `document.querySelector('.remote-connection-label')?.textContent.trim() === 'Connected'`)
      expect(await page.evaluate(`document.querySelector('.workspace__rail') === null && document.querySelector('.activity-bar') === null`)).toBe(true)
      await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
      await until(page, `document.querySelector('dialog.overlay--sessions-sheet[open] .session-row') !== null`)
      const sheet = await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open]').textContent`)
      expect(sheet).not.toContain("Selected machine")
      expect(sheet).not.toContain("Manage connection")
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail-footer').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[data-destination="settings"]')?.getAttribute('href') ?? null`)).toBe("/remote/settings")
    } finally { await page.close() }
  }, 180_000)
})

test("a one-use device enrollment expires when the tab becomes visible and never enters history", async () => {
  const page = await open("view=settings#screen/67", 390, 844)
  try {
    await until(page, `!!document.querySelector('[data-pairing-card]')`)
    expect(await page.evaluate(`document.querySelector('[data-pairing-card] .device-access-note')?.textContent?.trim() ?? ''`)).toContain("All existing and future Sessions are accessible while this device is connected.")
    expect(await page.evaluate(`document.querySelector('#device-settings') === null`)).toBe(true)
    await page.evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent.includes('Create enrollment code')).click()`)
    await until(page, `!!document.querySelector('[data-enrollment-expires]')`)
    const result = await page.evaluate(`(() => {
      const receipt = document.querySelector('[data-enrollment-expires]')
      const expires = Number(receipt.dataset.enrollmentExpires)
      const now = Date.now
      try {
        Date.now = () => expires
        document.dispatchEvent(new Event('visibilitychange'))
        return {visible: document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE'), retained: (location.href+JSON.stringify(history.state)).includes('AAAA-BBBB-CCCC-DDDD-EEEE'), expired:document.body.textContent.includes('Enrollment code expired')}
      } finally { Date.now = now }
    })()`)
    expect(result).toEqual({ visible: false, retained: false, expired: true })
  } finally { await page.close() }
}, 180_000)

const press = (label: string) => `[...document.querySelectorAll('button')].find(button => button.textContent.trim() === '${label}').click()`
const exposed = `(location.href + JSON.stringify(history.state) + JSON.stringify(localStorage) + JSON.stringify(sessionStorage))`
const timeLeft = `document.querySelector('[data-enrollment-controls] [role="timer"]')?.textContent ?? ''`

for (const [width, height] of [[1440, 900], [390, 844]] as const) {
  test(`a pending enrollment code shows its time left and is replaced and revoked at ${width}px`, async () => {
    const page = await open("view=settings#screen/67", width, height)
    try {
      await until(page, `!!document.querySelector('[data-pairing-card]')`)
      await page.evaluate(press("Create enrollment code"))
      await until(page, `document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE')`)
      expect(await page.evaluate(timeLeft)).toMatch(/^(10:00|9:5\d)$/)
      expect(await page.evaluate(`[...document.querySelectorAll('[data-pairing-card] button')].filter(button => button.getBoundingClientRect().left < 0 || button.getBoundingClientRect().right > window.innerWidth).map(button => button.textContent.trim())`)).toEqual([])
      await until(page, `/^9:5[0-8]$/.test(${timeLeft})`)

      await page.evaluate(press("New code"))
      await until(page, `document.body.textContent.includes('FFFF-GGGG-HHHH-JJJJ-KKKK')`)
      expect(await page.evaluate(`document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE')`)).toBe(false)

      await page.evaluate(press("Hide"))
      expect(await page.evaluate(`document.body.textContent.includes('FFFF-GGGG-HHHH-JJJJ-KKKK')`)).toBe(false)
      await page.evaluate(press("Back to devices"))
      await until(page, `document.body.textContent.includes('Start YCoding')`)
      await page.evaluate(`location.hash = '#settings/account'`)
      await openMore(page)
      await until(page, `!!document.querySelector('[aria-labelledby="device-settings"] [data-enrollment-controls]')`)
      expect(await page.evaluate(`[(${timeLeft}) !== '', document.documentElement.scrollWidth <= window.innerWidth]`)).toEqual([true, true])
      await page.evaluate(press("Revoke code"))
      await until(page, `document.body.textContent.includes('Enrollment code revoked. It no longer works.')`)
      expect(await page.evaluate(`[
        document.querySelector('[data-enrollment-controls]') === null,
        document.activeElement?.textContent.trim(),
        window.remoteEnrollmentReport(),
        /AAAA-BBBB|FFFF-GGGG/.test(${exposed}),
      ]`)).toEqual([true, "Create enrollment code", ["create", "replace enr_fixture_1", "revoke enr_fixture_2"], false])
    } finally { await page.close() }
  }, 180_000)
}

test("a hidden pending code still expires into a stated expired state", async () => {
  const page = await open("view=settings#screen/67", 390, 844)
  try {
    await until(page, `!!document.querySelector('[data-pairing-card]')`)
    await page.evaluate(press("Create enrollment code"))
    await until(page, `!!document.querySelector('[data-enrollment-expires]')`)
    await page.evaluate(`window.fixtureExpiry = Number(document.querySelector('[data-enrollment-expires]').dataset.enrollmentExpires)`)
    await page.evaluate(press("Hide"))
    await page.evaluate(`(() => { const expires = window.fixtureExpiry; Date.now = () => expires; document.dispatchEvent(new Event('visibilitychange')) })()`)
    await until(page, `document.body.textContent.includes('Enrollment code expired. Create a new code to pair a device.')`)
    expect(await page.evaluate(`[
      document.querySelector('[data-enrollment-controls]') === null,
      [...document.querySelectorAll('button')].some(button => button.textContent.trim() === 'Create enrollment code'),
    ]`)).toEqual([true, true])
  } finally { await page.close() }
}, 180_000)

test("a code that was already used is reported and cannot be revoked or replaced", async () => {
  for (const action of ["Revoke code", "New code"]) {
    const page = await open("view=settings&enrollment=used#screen/67", 390, 844)
    try {
      await until(page, `!!document.querySelector('[data-pairing-card]')`)
      await page.evaluate(press("Create enrollment code"))
      await until(page, `!!document.querySelector('[data-enrollment-controls]')`)
      await page.evaluate(press(action))
      await until(page, `document.body.textContent.includes('Enrollment code was already used. Revoke the paired device under Devices to remove its access.')`)
      expect(await page.evaluate(`[
        document.querySelector('[data-enrollment-controls]') === null,
        document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE'),
        window.remoteEnrollmentReport(),
      ]`)).toEqual([true, false, ["create"]])
    } finally { await page.close() }
  }
}, 180_000)

const controls = `!!document.querySelector('[data-enrollment-controls]')`
const enrollmentState = `({
  timer: /^(10:00|9:\\d\\d)$/.test(${timeLeft}),
  cannotShowAgain: document.body.textContent.includes('A pending code cannot be shown again. Replace it to get a new one, or revoke it.'),
  buttons: ['Replace enrollment code', 'Revoke code'].every(label => [...document.querySelectorAll('button')].some(button => button.textContent.trim() === label)),
  code: /AAAA-BBBB|FFFF-GGGG/.test(document.body.textContent + ${exposed}),
  clipped: [...document.querySelectorAll('[data-enrollment-controls] button')].filter(button => button.getBoundingClientRect().left < 0 || button.getBoundingClientRect().right > window.innerWidth).length,
})`
const pendingElsewhere = { timer: true, cannotShowAgain: true, buttons: true, code: false, clipped: 0 }

async function reload(page: Page, location: string, ready: string) {
  await page.navigate("about:blank")
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${location}`)
  await until(page, ready)
}

for (const [width, height] of [[1440, 900], [390, 844]] as const) {
  test(`after a reload both pages show the pending code without the code at ${width}px`, async () => {
    const query = `view=settings&enrollmentStore=reload${width}`
    const page = await open(`${query}#screen/67`, width, height)
    try {
      await until(page, `!!document.querySelector('[data-pairing-card]')`)
      await page.evaluate(press("Create enrollment code"))
      await until(page, `document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE')`)
      await reload(page, `${query}#screen/67`, controls)
      expect(await page.evaluate(`!!document.querySelector('[data-pairing-card] [data-enrollment-controls]')`)).toBe(true)
      expect(await page.evaluate(enrollmentState)).toEqual(pendingElsewhere)

      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}#settings/account`)
      await openMore(page)
      await until(page, `!!document.querySelector('[aria-labelledby="device-settings"] [data-enrollment-controls]')`)
      expect(await page.evaluate(enrollmentState)).toEqual(pendingElsewhere)

      await page.evaluate(press("Revoke code"))
      await until(page, `document.body.textContent.includes('Enrollment code revoked. It no longer works.') && !document.querySelector('[data-enrollment-controls]')`)
      expect(await page.evaluate(`[window.remoteEnrollmentReport().length, window.remoteEnrollmentReport()[0].startsWith('revoke enr_fixture_1_')]`)).toEqual([1, true])
    } finally { await page.close() }
  }, 180_000)
}

test("a second tab shows and revokes a pending code and the first tab drops it", async () => {
  const query = "view=settings&enrollmentStore=tabs#screen/67"
  const first = await open(query, 1440, 900)
  const second = await open("view=settings&enrollmentStore=idle#screen/67", 1440, 900)
  try {
    await until(first, `!!document.querySelector('[data-pairing-card]')`)
    await first.evaluate(press("Create enrollment code"))
    await until(first, `document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE')`)

    await second.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query.replace("#", "&tab=2#")}`)
    await until(second, controls)
    expect(await second.evaluate(enrollmentState)).toEqual(pendingElsewhere)
    await second.evaluate(press("Revoke code"))
    await until(second, `!document.querySelector('[data-enrollment-controls]')`)

    await first.evaluate(`document.dispatchEvent(new Event('visibilitychange'))`)
    await until(first, `document.body.textContent.includes('This enrollment code is no longer pending. It was used, revoked or replaced.')`)
    expect(await first.evaluate(`[document.body.textContent.includes('AAAA-BBBB-CCCC-DDDD-EEEE'), !!document.querySelector('[data-enrollment-controls]')]`)).toEqual([false, false])

    await second.evaluate(press("Create enrollment code"))
    await until(second, controls)
    await first.evaluate(`document.dispatchEvent(new Event('visibilitychange'))`)
    await until(first, controls)
    expect(await first.evaluate(enrollmentState)).toEqual(pendingElsewhere)
  } finally {
    await first.close()
    await second.close()
  }
}, 180_000)

for (const hash of ["screen/67", "settings/account"]) {
  test(`a failed pending-code read on #${hash} says so and claims nothing until it succeeds`, async () => {
    const store = `view=settings&enrollmentStore=failed-${hash.replace("/", "-")}`
    const creator = await open(`${store}#screen/67`, 390, 844)
    const page = await open("view=settings#screen/67", 390, 844)
    const failed = "Could not check for pending enrollment codes, so one may still be active. Synthetic enrollment read failed"
    try {
      await until(creator, `!!document.querySelector('[data-pairing-card]')`)
      await creator.evaluate(press("Create enrollment code"))
      await until(creator, controls)

      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${store}&enrollmentRead=failed#${hash}`)
      await openMore(page)
      await until(page, `document.body.textContent.includes('${failed}')`)
      expect(await page.evaluate(`[${controls}, /no pending/i.test(document.body.textContent)]`)).toEqual([false, false])
      await page.evaluate(`window.remoteAllowEnrollmentReads()`)
      await page.evaluate(press("Check again"))
      await until(page, controls)
      expect(await page.evaluate(`document.body.textContent.includes('Could not check for pending enrollment codes')`)).toBe(false)
      expect(await page.evaluate(enrollmentState)).toEqual(pendingElsewhere)
    } finally {
      await creator.close()
      await page.close()
    }
  }, 180_000)
}
