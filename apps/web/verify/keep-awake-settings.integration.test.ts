import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"

const port = 4423
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (
      await fetch(`http://127.0.0.1:${port}/verify/keep-awake-settings-fixture.html`).then(
        (response) => response.ok,
        () => false,
      )
    ) {
      browser = await launchBrowser(executable, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Keep machine awake fixture did not start")
})
afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const control = `document.querySelector('input[aria-labelledby="machine-awake-label"]')`
const label = `${control}.nextElementSibling.textContent`
const detail = `document.getElementById('machine-awake-status').textContent`
const help = `document.querySelector('button[aria-controls="machine-awake-safety"]')`
const caution = `(document.getElementById('machine-awake-summary') ?? document.getElementById('machine-awake-caveat'))`
const count = (operation: "get" | "set") =>
  `window.keepAwakeFixture.calls.filter(call => call.operation === 'keepAwake.${operation}').length`

async function until(page: Pick<Page, "evaluate">, expression: string) {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(30)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

async function open(read = "held", theme = "light", width = 1440, height = 900, monitoring = "unsupported") {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.setCoarsePointer(width < 768)
  await page.setReducedMotion(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/keep-awake-settings-fixture.html?read=${read}&theme=${theme}&monitoring=${monitoring}`)
  await until(page, `${control} !== null`)
  return page
}

test("machine monitoring settles without moving Settings and wraps a long build on phones", async () => {
  const page = await open("off", "light", 320, 800, "held")
  try {
    await until(page, `window.keepAwakeFixture.calls.some(call => call.operation === 'monitoring.get')`)
    const following = () => page.evaluate(`document.getElementById('following-settings').getBoundingClientRect().top`, decodeNumber)
    const before = await following()
    await page.evaluate(`window.keepAwakeFixture.releaseMonitoring()`)
    await until(page, `document.querySelector('.machine-monitoring')?.textContent.includes('800 retained samples')`)
    expect(await following()).toBe(before)
    expect(await page.evaluate(`(() => {
      const row = document.querySelector('.machine-monitoring'), region = row.querySelector('[aria-label="Monitoring report"]');
      return { live: row.textContent.includes('healthy'), stale: row.textContent.includes('Historical · stale'), provider: row.textContent.includes('Provider aggregate · unavailable'), fits: document.documentElement.scrollWidth <= innerWidth && region.scrollWidth <= region.clientWidth, keyboard: region.tabIndex === 0, evidence: ['Last observed', 'Cohort warm', 'Cohort cold', '17', 'window loss unknown', 'Regression hypothesis', '25.0%', '5 retained tasks created in window', 'Recorded completed: 2', 'Recorded lost: 0'].every(text => row.textContent.includes(text)) };
    })()`, decodeRecord)).toEqual({ live: true, stale: true, provider: true, fits: true, keyboard: true, evidence: true })
  } finally { await page.close() }
}, 20_000)

describe("Settings Keep machine awake", () => {
  test("phone safety help exposes the whole desktop explanation without changing the switch", async () => {
    for (const theme of ["light", "dark"]) {
      const wide = await open("off", theme)
      const phone = await open("off", theme, 390, 844)
      try {
        await until(wide, `${label} === 'Off'`)
        await until(phone, `${label} === 'Off'`)
        const explanation = await wide.evaluate(`document.getElementById('machine-awake-caveat').textContent`, decodeString)
        expect(await wide.evaluate(`(() => {
          const box = node => node.getBoundingClientRect(), label = document.createRange();
          label.selectNodeContents(document.getElementById('machine-awake-label'));
          const caveat = document.getElementById('machine-awake-caveat'), probe = document.createElement('span');
          probe.style.cssText = 'position:absolute;width:68ch'; caveat.append(probe);
          const result = { nearby: box(${control}.closest('label')).left - box(label).right <= 16, measure: Math.abs(box(caveat).width - box(probe).width) <= 1 };
          probe.remove(); return result;
        })()`)).toEqual({ nearby: true, measure: true })
        expect(await phone.evaluate(`(() => {
          const button = ${help}, region = document.getElementById('machine-awake-safety');
          return { name: button?.textContent.trim(), expanded: button?.getAttribute('aria-expanded'), hidden: region?.inert, visibleWarning: ${control}.getAttribute('aria-describedby')?.split(' ').some(id => /battery.*heat/.test(document.getElementById(id)?.innerText ?? '')) };
        })()`)).toEqual({ name: "Keep-awake safety details", expanded: "false", hidden: true, visibleWarning: true })
        await phone.evaluate(`${help}.focus()`)
        await phone.pressKey("Enter", "Enter", 13, "\r")
        expect(await phone.evaluate(`(() => {
          const button = ${help}, region = document.getElementById('machine-awake-safety'), box = button.getBoundingClientRect(), style = getComputedStyle(button);
          const clearance = parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset);
          return { focused: document.activeElement === button && button.matches(':focus-visible') && style.outlineStyle === 'solid', expanded: button.getAttribute('aria-expanded'), accessible: !region.inert && !region.hasAttribute('aria-hidden'), height: box.height, clearance: box.left >= clearance && box.right <= innerWidth - clearance && box.top >= clearance && box.bottom <= innerHeight - clearance, text: document.getElementById('machine-awake-caveat').innerText, requests: ${count("set")}, checked: ${control}.checked, fits: document.documentElement.scrollWidth <= innerWidth };
        })()`, decodeRecord)).toMatchObject({ focused: true, expanded: "true", accessible: true, height: 44, clearance: true, text: explanation, requests: 0, checked: false, fits: true })
        await phone.pressKey(" ", "Space", 32)
        expect(await phone.evaluate(`({ expanded: ${help}.getAttribute('aria-expanded'), focused: document.activeElement === ${help}, hidden: document.getElementById('machine-awake-safety').inert, requests: ${count("set")} })`)).toEqual({ expanded: "false", focused: true, hidden: true, requests: 0 })
      } finally {
        await phone.close()
        await wide.close()
      }
    }
  }, 30000)

  test("renders display and activity states without claiming unlock across sizes and themes", async () => {
    for (const width of [320, 390, 1440]) for (const theme of ["light", "dark"]) for (const mode of ["assertions-on", "activity-error"]) {
      const page = await open(mode, theme, width)
      try {
        await until(page, `${label} === 'On'`)
        expect(await page.evaluate(detail)).toContain(`Display on; activity ${mode === "activity-error" ? "error" : "on"}`)
        await page.evaluate(`${help}?.click()`)
        expect(await page.evaluate(`document.getElementById('machine-awake-caveat').textContent`)).toContain("deliberate locks and managed policy")
        expect(await page.evaluate(`document.getElementById('machine-awake-status').dataset.tone`)).toBe(mode === "activity-error" ? "attention" : "neutral")
        expect(await page.evaluate("document.documentElement.scrollWidth <= document.documentElement.clientWidth")).toBe(true)
      } finally {
        await page.close()
      }
    }
  }, 60_000)
  test("renders foreign lid ownership without claiming local lid control or overflowing", async () => {
    for (const width of [320, 390, 1440]) for (const theme of ["light", "dark"]) {
      const page = await open("foreign-owner", theme, width)
      try {
        await until(page, `${label} === 'On' && !${control}.disabled`)
        expect(await page.evaluate(detail)).toContain("lid held by another YCoding process")
        expect(await page.evaluate(`${control}.checked`)).toBe(false)
        expect(await page.evaluate("document.documentElement.scrollWidth <= document.documentElement.clientWidth")).toBe(true)
      } finally {
        await page.close()
      }
    }
  })
  test("renders idle/lid parts and a sleep hold separately from the manual switch", async () => {
    for (const mode of ["sleep-held", "lid-error"]) {
      const page = await open(mode, "dark", 390)
      try {
        await until(page, `${label} === 'On' && !${control}.disabled`)
        expect(await page.evaluate(`${control}.checked`)).toBe(mode !== "sleep-held")
        expect(await page.evaluate(detail)).toMatch(mode === "sleep-held" ? /Idle on; lid on.*deferred Session/ : /lid-closed keep-awake could not be armed/)
        expect(await page.evaluate(`${caution}.textContent`)).toMatch(/battery.*heat/)
      } finally {
        await page.close()
      }
    }
  })
  test("shows the backend state, sizes the status to its content, and changes it only from a keyboard action without browser persistence", async () => {
    for (const width of [320, 390, 1440])
      for (const theme of ["light", "dark"]) {
        const page = await open("held", theme, width)
        try {
          expect(
            await page.evaluate(
              `({ label: ${label}, disabled: ${control}.disabled, checked: ${control}.checked })`,
            ),
          ).toEqual({ label: "Checking", disabled: true, checked: false })
          const before = await page.evaluate("JSON.stringify(localStorage)", decodeString)
          expect(await page.evaluate(`${caution}.textContent`)).toMatch(
            width < 768 ? /battery.*heat/ : /macOS.*idle sleep and lid-closed sleep.*battery.*stops or restarts/,
          )
          await page.evaluate(`window.keepAwakeFixture.releaseRead('off')`)
          await until(page, `${label} === 'Off' && !${control}.disabled`)
          expect(
            await page.evaluate(
              `({ gap: ${caution}.getBoundingClientRect().top - document.getElementById('machine-awake-status').getBoundingClientRect().bottom, clipped: document.getElementById('machine-awake-status').scrollHeight > document.getElementById('machine-awake-status').clientHeight })`,
            ),
          ).toEqual({ gap: expect.any(Number), clipped: false })
          expect(
            await page.evaluate(
              `${caution}.getBoundingClientRect().top - document.getElementById('machine-awake-status').getBoundingClientRect().bottom`,
            ),
          ).toBeLessThanOrEqual(24)
          expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
          if (width < 768)
            expect(
              await page.evaluate(`${control}.closest('label').getBoundingClientRect().height`),
            ).toBeGreaterThanOrEqual(44)
          await page.evaluate(`${control}.focus()`)
          expect(await page.evaluate(`${control}.matches(':focus-visible')`)).toBe(true)
          await page.pressKey(" ", "Space", 32)
          await until(page, `${count("set")} === 1`)
          expect(
            await page.evaluate(
              `({ disabled: ${control}.disabled, checked: ${control}.checked, message: ${detail} })`,
            ),
          ).toEqual({ disabled: true, checked: false, message: "Turning on…" })
          await page.evaluate(`window.keepAwakeFixture.releaseSet('on')`)
          await until(page, `${label} === 'On' && !${control}.disabled`)
          expect(await page.evaluate(`${control}.checked`)).toBe(true)
          expect(
            await page.evaluate(
              `window.keepAwakeFixture.calls.find(call => call.operation === 'keepAwake.set').request.input`,
            ),
          ).toEqual({ enabled: true })
          expect(await page.evaluate(`JSON.stringify(localStorage)`)).toBe(before)
        } finally {
          await page.close()
        }
      }
  }, 60_000)

  test("old, silent, unsupported, failed, and machine-error answers stay explicit instead of pretending to be Off", async () => {
    for (const [mode, state, disabled, expected] of [
      ["old", "Read failed", true, /Update YCoding/],
      ["silent", "No answer", true, /did not answer.*Update YCoding/],
      ["unsupported", "Unsupported", true, /only on macOS/],
      ["failed", "Read failed", true, /Machine request failed/],
      ["error", "Error", false, /ended unexpectedly/],
    ] as const) {
      const page = await open(mode, "dark", 390)
      try {
        await until(page, `${label} === '${state}'`)
        expect(await page.evaluate(`${control}.disabled`)).toBe(disabled)
        expect(await page.evaluate(`${control}.checked`)).toBe(false)
        expect(await page.evaluate(detail)).toMatch(expected)
        expect(
          await page.evaluate(`document.getElementById('machine-awake-status').getAttribute('aria-live')`),
        ).toBe("polite")
        expect(await page.evaluate(count("set"))).toBe(0)
        if (mode === "failed" || mode === "silent") {
          await page.evaluate(
            `window.keepAwakeFixture.read('on'); document.querySelector('[aria-label="Retry Keep machine awake"]').click()`,
          )
          await until(page, `${label} === 'On'`)
          expect(await page.evaluate(count("get"))).toBe(2)
        }
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("unknown changes reconcile once without replay or confirmation; failure keeps the reported state", async () => {
    const page = await open("off")
    try {
      await until(page, `${label} === 'Off'`)
      await page.evaluate(
        `window.keepAwakeFixture.read('on'); window.keepAwakeFixture.mutation('silent'); ${control}.click()`,
      )
      await until(page, `${label} === 'On' && ${detail}.includes('unconfirmed')`)
      expect(await page.evaluate(count("set"))).toBe(1)
      expect(await page.evaluate(count("get"))).toBe(2)
      expect(await page.evaluate(detail)).not.toMatch(/turned on|confirmed on/)
      await page.evaluate(`window.keepAwakeFixture.mutation('failed'); ${control}.click()`)
      await until(page, `${detail}.includes('Machine request failed')`)
      expect(await page.evaluate(label)).toBe("On")
      expect(await page.evaluate(`${control}.checked`)).toBe(true)
    } finally {
      await page.close()
    }
  })

  test("switches and reconnects read the owning machine, ignore late answers, and reread when Settings reopens", async () => {
    const page = await open("held")
    try {
      await page.evaluate(`window.keepAwakeFixture.store.connect('dev_laptop')`)
      await until(page, `${count("get")} === 2`)
      await page.evaluate(`window.keepAwakeFixture.releaseRead('on')`)
      expect(await page.evaluate(label)).toBe("Checking")
      await page.evaluate(`window.keepAwakeFixture.releaseRead('off'); window.keepAwakeFixture.read('off')`)
      await until(page, `${label} === 'Off'`)
      await page.evaluate(`${control}.click()`)
      await until(page, `${count("set")} === 1`)
      await page.evaluate(`window.keepAwakeFixture.drop()`)
      await until(page, `${label} === 'Machine offline' && ${control}.disabled`)
      await page.evaluate(`window.keepAwakeFixture.reconnect()`)
      await until(page, `${label} === 'Off' && ${detail}.includes('unconfirmed')`)
      await page.evaluate(`window.keepAwakeFixture.releaseSet('on')`)
      expect(await page.evaluate(label)).toBe("Off")
      expect(await page.evaluate(count("set"))).toBe(1)
      await page.evaluate(`window.keepAwakeFixture.show(false)`)
      await until(page, `${control} === null`)
      const before = await page.evaluate(count("get"), decodeNumber)
      await page.evaluate(`window.keepAwakeFixture.read('on'); window.keepAwakeFixture.show(true)`)
      await until(page, `${label} === 'On'`)
      expect(await page.evaluate(count("get"))).toBe(before + 1)
      expect(await page.evaluate(count("set"))).toBe(1)
    } finally {
      await page.close()
    }
  })
})
