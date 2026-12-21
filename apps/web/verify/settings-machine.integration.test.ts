import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 5183
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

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
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function until(page: Page, expression: string) {
  for (let attempt = 0; attempt < 240; attempt += 1) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(40)
  }
  throw new Error(`Page did not settle: ${expression}`)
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
  }, 30_000)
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
}, 30_000)
