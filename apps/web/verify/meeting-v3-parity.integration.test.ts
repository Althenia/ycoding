import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((r) => r.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 320) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const openMeeting = async (screen: number, width: number, height: number) => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded#screen/${screen}`)
  await until(page, `document.querySelector(".app--meetings .meeting-page-host") !== null`, `meeting screen #${screen}`, 800)
  await page.evaluate(`document.fonts.ready.then(() => true)`)
  return page
}

const decodeMeetingState = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    hostMaxInlineSize: decodeString(row.hostMaxInlineSize),
    composerDisplay: decodeString(row.composerDisplay),
    hasIdleLed: decodeBoolean(row.hasIdleLed),
    ledAnimationName: decodeString(row.ledAnimationName),
    text: decodeString(row.text),
    winOverflowX: decodeNumber(row.winOverflowX),
    scrollOverflowX: decodeNumber(row.scrollOverflowX),
  }
}

const meetingState = (page: Page) => page.evaluate(`(() => {
  const host = document.querySelector(".meeting-page-host")
  const composer = document.querySelector(".composer-resident")
  const led = document.querySelector(".meeting-led")
  const scroll = document.querySelector(".workspace__scroll")
  return {
    hostMaxInlineSize: getComputedStyle(host).maxInlineSize,
    composerDisplay: composer ? getComputedStyle(composer).display : "none",
    hasIdleLed: Boolean(led?.classList.contains("meeting-led--idle")),
    ledAnimationName: led ? getComputedStyle(led).animationName : "none",
    text: (host?.textContent ?? "").replace(/\\s+/g, " ").trim(),
    winOverflowX: document.documentElement.scrollWidth - window.innerWidth,
    scrollOverflowX: scroll ? scroll.scrollWidth - scroll.clientWidth : 0,
  }
})()`, decodeMeetingState)

test("Idle transcript has no recording signal and fits wide, tablet and phone widths", async () => {
  for (const [width, height] of [[1363, 936], [950, 816], [375, 812]] as const) {
    const page = await openMeeting(24, width, height)
    try {
      const idle = await meetingState(page)

      expect(idle.hostMaxInlineSize).toBe("none")
      expect(idle.composerDisplay).toBe("none")
      expect(idle.hasIdleLed).toBe(true)
      expect(idle.ledAnimationName).toBe("none")
      expect(idle.text).toContain("No active meeting")
      expect(idle.text).not.toContain("Listening")
      expect(await page.evaluate(`(() => {
        const grid = document.querySelector(".meeting-live-grid")
        const send = document.querySelector('.meeting-ask button[type="submit"]')
        return [getComputedStyle(document.querySelector(".workspace__scroll")).padding,
          grid.offsetHeight, getComputedStyle(grid).gridTemplateColumns.split(" ").length,
          send.offsetHeight === send.offsetWidth && parseFloat(getComputedStyle(send).borderRadius) >= send.offsetWidth / 2]
      })()`)).toEqual(["0px", width > 815 ? height - 313 : expect.any(Number), width > 815 ? 2 : 1, true])
      expect(idle.text).toContain("Transcript")
      expect(idle.text).toContain("Live notes")
      expect(idle.text).not.toContain("Questions")
      expect(idle.text).toContain("Decisions")
      expect(idle.winOverflowX).toBeLessThanOrEqual(0)
      expect(idle.scrollOverflowX).toBeLessThanOrEqual(0)
    } finally {
      await page.close()
    }
  }
}, 45_000)

test("Start needs a link, waits for admission, and Stop ends the fixture meeting once", async () => {
  const activePage = await openMeeting(23, 1363, 936)
  try {
    await until(activePage, `!!document.querySelector(".meeting-record-cta:enabled")`, "meeting ready")
    const clicked = await activePage.evaluate(`(() => {
      const btn = [...document.querySelectorAll(".meeting-page-host button")].find((b) => b.textContent?.includes("Start recording"))
      if (!btn) return false
      btn.click()
      return true
    })()`, decodeBoolean)
    expect(clicked).toBe(true)
    const mutations = `window.remoteMutationReport().filter(x => x.operation.startsWith('meeting.'))`
    expect(await activePage.evaluate(mutations)).toEqual([])
    expect(await activePage.evaluate(`document.activeElement.matches(".meeting-link-editor input")`)).toBe(true)
    await activePage.evaluate(`(() => {
      const input = document.activeElement
      input.value = "abc-defg-hij"
      input.dispatchEvent(new Event("input", { bubbles: true }))
      document.querySelector(".meeting-record-cta").click()
    })()`)
    await until(activePage, `document.querySelector(".meeting-meter-area")?.textContent.includes("Waiting for admission")`, "waiting for admission")
    expect(await activePage.evaluate(`${mutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.join"])
    expect(await activePage.evaluate(`${mutations}[1].input`)).toMatchObject({ meet: "abc-defg-hij", source: "meet-tab", include_mic: false })
    expect(await activePage.evaluate(`document.querySelector(".meeting-led--idle") !== null && !document.querySelector(".meeting-meter--moving")`)).toBe(true)
    expect(await activePage.evaluate(`document.querySelector(".meeting-control-actions").innerText`)).toContain("Stop")
    await activePage.evaluate(`window.admitParticipant()`)
    await until(activePage, `document.querySelector(".meeting-live-meter") !== null`, "participant admission")

    const activeText = await meetingState(activePage)

    expect(activeText.hasIdleLed).toBe(false)
    expect(activeText.text).not.toContain("No active meeting")
    expect(activeText.winOverflowX).toBeLessThanOrEqual(0)
    expect(activeText.ledAnimationName).toBe("meeting-pulse")
    expect(activeText.text).toContain("Listening")
    await activePage.evaluate(`(() => {
      const field = document.querySelector('.meeting-ask input')
      field.value = 'Review retry timing 21'
      field.dispatchEvent(new Event('input', { bubbles: true }))
      field.form.requestSubmit()
    })()`)
    await until(activePage, `!!document.querySelector('.meeting-answer [data-segment-ref="line-21"]')`, "read-only answer with live source")
    expect(await activePage.evaluate(`document.querySelector('.meeting-answer').innerText`)).toContain("Review retry timing 21")
    await activePage.evaluate(`document.querySelector('.meeting-answer [data-segment-ref="line-21"]').click()`)
    await until(activePage, `document.activeElement?.dataset.segment === 'line-21'`, "cited transcript line")
    expect(await activePage.evaluate(`${mutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.join"])
    await activePage.setReducedMotion(true)
    await until(activePage, `getComputedStyle(document.querySelector(".meeting-led")).animationName === "none" && !document.querySelector(".meeting-live-meter").getAnimations({subtree: true}).length`, "reduced motion")
    await activePage.evaluate(`document.querySelector(".meeting-control-actions .button--danger").click()`)
    await until(activePage, `${mutations}.length === 3 && !document.querySelector(".meeting-live-meter")`, "stop")
    expect(await activePage.evaluate(`${mutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.join", "meeting.leave"])
    await until(activePage, `!!document.querySelector(".meeting-recap-grid .meeting-entry__byline")`, "stopped meeting recap")
    expect(await activePage.evaluate(`getComputedStyle(document.querySelector(".meeting-recap .meeting-entry__byline")).display`)).toBe("none")
    expect(await activePage.evaluate(`document.querySelector(".meeting-recap-grid").offsetHeight`)).toBe(661)
  } finally {
    await activePage.close()
  }
}, 45_000)

test("Meetings recap (#27) and translation (#113) render truthful states at wide, tablet and phone widths", async () => {
  for (const [width, height] of [[1363, 936], [950, 816], [375, 812]] as const) {
    const recap = await openMeeting(27, width, height)
    try {
      const state = await meetingState(recap)

      expect(state.hostMaxInlineSize).toBe("none")
      expect(state.composerDisplay).toBe("none")
      expect(await recap.evaluate(`document.querySelector(".meeting-empty-band").offsetHeight`)).toBeGreaterThanOrEqual(width <= 815 ? 120 : 154)
      expect(await recap.evaluate(`document.querySelector(".meeting-empty-view").offsetWidth`)).toBeLessThanOrEqual(945)
      expect(await recap.evaluate(`getComputedStyle(document.querySelector(".meeting-meta-row")).borderBottomWidth`)).toBe("1px")
      expect(state.text).toContain("MEETING ENDED")
      expect(state.text).toContain("No speech detected")
      expect(state.text).toContain("New meeting")
      expect(state.winOverflowX).toBeLessThanOrEqual(0)
      expect(state.scrollOverflowX).toBeLessThanOrEqual(0)

      const returned = await recap.evaluate(`(() => {
        const btn = [...document.querySelectorAll(".meeting-page-host button")].find((b) => b.textContent?.includes("New meeting"))
        if (!btn) return false
        btn.click()
        return true
      })()`, decodeBoolean)
      expect(returned).toBe(true)
      await until(recap, `document.querySelector(".meeting-page-host")?.textContent?.includes("Start recording") === true`, "New meeting return view", 120)
    } finally {
      await recap.close()
    }

    const tr = await openMeeting(113, width, height)
    try {
      const state = await meetingState(tr)

      expect(state.hostMaxInlineSize).toBe("none")
      expect(state.composerDisplay).toBe("none")
      expect(await tr.evaluate(`document.querySelector(".meeting-translation").offsetWidth`)).toBeLessThanOrEqual(945)
      expect(await tr.evaluate(`getComputedStyle(document.querySelector(".meeting-translation [role=tablist]")).gridTemplateColumns.split(" ").length`)).toBe(3)
      await tr.evaluate(`document.querySelector('.meeting-translation [aria-selected="true"]').focus()`)
      await tr.pressKey("Home", "Home", 36)
      expect(await tr.evaluate(`document.activeElement.textContent`)).toBe("Original")
      await tr.pressKey("ArrowRight", "ArrowRight", 39)
      expect(await tr.evaluate(`document.activeElement.matches('[aria-selected="true"]') && document.activeElement.textContent`)).toBe("Translation")
      expect(state.text).toContain("Meeting translation")
      expect(state.text).toContain("gemini-4-live-translate")
      expect(state.winOverflowX).toBeLessThanOrEqual(0)
      expect(state.scrollOverflowX).toBeLessThanOrEqual(0)
    } finally {
      await tr.close()
    }
  }
}, 45_000)

test("#23 ribbon follows motion changes and its controls fit the phone", async () => {
  const page = await openMeeting(23, 375, 812)
  try {
    const changed = `new Promise(resolve => {
      const canvas = document.querySelector(".meeting-ribbon")
      const before = canvas.toDataURL()
      setTimeout(() => resolve(before !== canvas.toDataURL()), 180)
    })`
    expect(await page.evaluate(changed)).toBe(true)
    await page.setReducedMotion(true)
    await until(page, `getComputedStyle(document.querySelector(".meeting-surface")).animationName === "none"`, "reduced motion")
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
    expect(await page.evaluate(changed)).toBe(false)
    expect(await page.evaluate(`document.querySelector(".meeting-home").scrollWidth - document.querySelector(".meeting-home").clientWidth`)).toBe(0)
    await page.setReducedMotion(false)
    expect(await page.evaluate(changed)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector(".meeting-surface")).animationDuration`)).toBe("0.39s")
    expect(await page.evaluate(`getComputedStyle(document.querySelector(".meeting-surface")).animationTimingFunction`)).toBe("cubic-bezier(0.2, 0.82, 0.26, 1)")
  } finally {
    await page.close()
  }
}, 30_000)

for (const screen of [25, 26, 114]) {
  test(`#${screen} navigation keeps controls available without joining or recording`, async () => {
    const page = await openMeeting(screen, 1363, 936)
    try {
      for (const [width, height] of [[1363, 936], [950, 816], [816, 816], [815, 816], [375, 812]] as const) {
        await page.setViewport(width, height)
        expect(await page.evaluate(`document.querySelector('.meeting-page-host').scrollWidth <= document.querySelector('.meeting-page-host').clientWidth`)).toBe(true)
        expect(await page.evaluate(`document.querySelectorAll('.meeting-led:not(.meeting-led--idle), .meeting-meter--moving').length`)).toBe(0)
        if (screen === 25) expect(await page.evaluate(`document.querySelector('.meeting-page-host').innerText`)).toContain("Start a meeting to pause")
        if (screen === 26) expect(await page.evaluate(`document.querySelector('.meeting-ask input').disabled`)).toBe(false)
        if (screen === 114) expect(await page.evaluate(`document.querySelector('.meeting-empty-band').innerText`)).toContain("No speech detected")
      }
      if (screen === 114) {
        await page.evaluate(`document.querySelector('.meeting-empty-actions button:last-child').click()`)
        expect(await page.evaluate(`document.querySelector('.meeting-source-popover').innerText`)).toContain("System audio")
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement.matches('.meeting-source-row button:first-child')`)).toBe(true)
      }
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally {
      await page.close()
    }
  }, 30_000)
}
