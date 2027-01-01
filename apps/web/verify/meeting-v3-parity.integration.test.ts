import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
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

const meetingScreens = { 23: "home", 24: "live", 25: "paused", 26: "ask", 27: "recap", 42: "sources", 113: "translation", 114: "empty" }
type MeetingScreen = keyof typeof meetingScreens
const meetingScroll = `document.querySelector('.meeting-page-host').closest('.workspace__scroll, .phone__scroll')`

const numberedMeeting = async (page: Page, screen: MeetingScreen, width: number) => {
  const shell = width < 768 ? ".phone .phone__scroll .phone__page[aria-busy=false]" : ".app--meetings .workspace__scroll"
  const target = `${shell} .meeting-page-host[data-meeting-screen=${meetingScreens[screen]}] .meeting-surface[data-screen=${meetingScreens[screen]}]`
  await until(page, `document.querySelector('${target}')?.checkVisibility()`, `meeting screen #${screen} at ${width}px`, 800)
  expect(await page.evaluate(`[
    location.hash, document.querySelectorAll('.meeting-page-host').length,
    !!document.querySelector('${target}').closest('[inert]'), !!document.querySelector('${width < 768 ? ".app, .composer-resident" : ".phone"}')
  ]`)).toEqual([`#screen/${screen}`, 1, false, false])
  await page.evaluate(`document.fonts.ready.then(() => true)`)
}

const openMeeting = async (screen: MeetingScreen, width: number, height: number, record?: "silent") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded${record ? "&meetingRecord=silent" : ""}#screen/${screen}`)
  await numberedMeeting(page, screen, width)
  if (record) await until(page, `window.requestLog.some(row => row.operation === 'meeting.intelligence' && row.input.meeting_id === 'meeting_fixture') && document.querySelector('.meeting-empty-band')?.innerText.includes('No speech detected')`, "confirmed silent meeting")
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
  const composer = document.querySelector(".composer-resident, .phone-compose")
  const led = document.querySelector(".meeting-led")
  const scroll = ${meetingScroll}
  return {
    hostMaxInlineSize: getComputedStyle(host).maxInlineSize,
    composerDisplay: composer ? getComputedStyle(composer).display : "none",
    hasIdleLed: Boolean(led?.classList.contains("meeting-led--idle")),
    ledAnimationName: led ? getComputedStyle(led).animationName : "none",
    text: (host?.textContent ?? "").replace(/\\s+/g, " ").trim(),
    winOverflowX: document.documentElement.scrollWidth - window.innerWidth,
    scrollOverflowX: scroll.scrollWidth - scroll.clientWidth,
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
        return [getComputedStyle(${meetingScroll}).padding,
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

const meetingMutations = `window.remoteMutationReport().filter(x => x.operation.startsWith('meeting.'))`
const inputLink = (page: Page, link: string) => page.evaluate(`(() => {
  const input = document.querySelector('.meeting-link-editor input')
  input.value = ${JSON.stringify(link)}
  input.dispatchEvent(new Event('input', { bubbles: true }))
})()`)
const startTwice = (page: Page) => page.evaluate(`(() => {
  const start = document.querySelector('.meeting-record-cta')
  start.click()
  start.click()
})()`)

const linkButton = `document.querySelector('.meeting-source-row button:last-child')`
const doneButton = `document.querySelector('.meeting-link-editor button')`

for (const dismiss of ["toggle", "Escape", "remove", "navigate"] as const) {
  test(`Meet privacy: ${dismiss} discards the link and Start requests host consent only`, async () => {
    const page = await openMeeting(dismiss === "toggle" ? 42 : 23, 950, 816)
    try {
      await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "start available")
      await page.evaluate(`${linkButton}.click()`)
      await inputLink(page, "abc-defg-hij")
      if (dismiss === "toggle") await page.evaluate(`${linkButton}.click()`)
      if (dismiss === "Escape") {
        await page.evaluate(`document.querySelector('.meeting-link-editor input').focus()`)
        await page.pressEscape()
      }
      if (dismiss === "remove") {
        await page.evaluate(`${doneButton}.click(); ${linkButton}.click()`)
        await inputLink(page, "")
        await page.evaluate(`${doneButton}.click()`)
      }
      if (dismiss === "navigate") {
        await page.evaluate(`document.querySelector('.audio-bar [aria-label="Voice & audio"]').click()`)
        await until(page, `!!document.querySelector('.audio-voices')`, "voice page")
        await page.pressEscape()
        await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "meeting restored")
      }
      expect(await page.evaluate(`!!document.querySelector('.meeting-link-editor')`)).toBe(false)
      await startTwice(page)
      await until(page, `${meetingMutations}.length > 0`, "Start sent")
      expect(await page.evaluate(meetingMutations)).toMatchObject([{ operation: "meeting.start", input: { capture_source: "meet-tab", include_mic: false } }])
      await until(page, `document.querySelector('.meeting-home h1')?.textContent === 'Meeting ready'`, "waiting for host")
      expect(await page.evaluate(`${meetingMutations}.map(x => x.operation)`)).toEqual(["meeting.start"])
    } finally { await page.close() }
  }, 45_000)
}

test("Meet privacy: Done keeps a corrected attachment visible and joins only the confirmed room", async () => {
  const page = await openMeeting(23, 375, 812)
  try {
    await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "start available")
    await page.evaluate(`${linkButton}.click()`)
    await inputLink(page, "invalid")
    await page.evaluate(`${doneButton}.click()`)
    expect(await page.evaluate(`!!document.querySelector('.meeting-link-editor .field__error')`)).toBe(true)
    await inputLink(page, "xyz-abcd-efg")
    await page.evaluate(`${doneButton}.click()`)
    expect(await page.evaluate(`${linkButton}.textContent.trim()`)).toBe("Meet attached")
    expect(await page.evaluate(meetingMutations)).toEqual([])
    await startTwice(page)
    await until(page, `${meetingMutations}.length === 2`, "one join")
    expect(await page.evaluate(`${meetingMutations}.map(x => [x.operation, x.input.meet ?? ''])`)).toEqual([["meeting.start", ""], ["meeting.join", "xyz-abcd-efg"]])
  } finally { await page.close() }
}, 45_000)

for (const [screen, width, height] of [[23, 375, 812], [42, 950, 816]] as const) {
  test(`#${screen} a single blank Start requests the chosen host source and waits for consent in the same room`, async () => {
    const page = await openMeeting(screen, width, height)
    try {
      await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "ready to start")
      const mic = `document.querySelector('.meeting-source-row button[aria-pressed]')`
      const attach = `document.querySelector('.meeting-source-row button:last-child')`
      expect(await page.evaluate(`${mic}.textContent.trim()`)).toBe("Mic off")
      if (screen === 42) {
        await page.evaluate(`(() => {
          if (!document.querySelector('.meeting-source-option')) document.querySelector('.meeting-source-row button').click()
          const option = [...document.querySelectorAll('.meeting-source-option')].find(button => button.textContent.includes('System audio'))
          option.click()
        })()`)
        await page.evaluate(`${mic}.click()`)
        await page.evaluate(`${attach}.click()`)
        await inputLink(page, "   ")
      }
      expect(await page.evaluate(meetingMutations)).toEqual([])
      await startTwice(page)
      await until(page, `document.querySelector('.meeting-home h1')?.textContent === 'Meeting ready'`, "one unjoined meeting")
      expect(await page.evaluate(`${meetingMutations}.map(x => x.operation)`)).toEqual(["meeting.start"])
      expect(await page.evaluate(`${meetingMutations}[0].input`)).toEqual({ request_id: expect.any(String), capture_source: screen === 42 ? "system-audio" : "meet-tab", include_mic: screen === 42 })
      const ready = await meetingState(page)
      expect(ready.text).toContain("Not recording")
      expect(ready.text).toContain("connected computer")
      expect(ready.text).not.toContain("Open private chat")
      expect(ready.text).not.toContain("Start recording")
      expect(ready.text).toContain(screen === 42 ? "System audio" : "Meet tab")
      expect(ready.text).toContain(screen === 42 ? "Mic on" : "Mic off")
      expect(ready.text).not.toContain("Listening")
      expect(ready.winOverflowX).toBeLessThanOrEqual(0)
      expect(ready.scrollOverflowX).toBeLessThanOrEqual(0)
      expect(await page.evaluate(`document.querySelector('.meeting-link-editor, .meeting-live-meter, .meeting-led:not(.meeting-led--idle)') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.meeting-home .button--danger')?.textContent.trim()`)).toBe("Stop")
      if (screen === 23) {
        await page.evaluate(`document.querySelector('.meeting-home .button--danger').click()`)
        await until(page, `${meetingMutations}.length === 2`, "stopped before sharing")
        expect(await page.evaluate(`${meetingMutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.leave"])
        return
      }
      await page.evaluate(`document.querySelector('.meeting-source-row button').click()`)
      await page.evaluate(`[...document.querySelectorAll('.meeting-source-option')].find(button => button.textContent.includes('Meet tab')).click()`)
      await until(page, `${meetingMutations}.length === 2 && ${mic}.getAttribute('aria-disabled') !== 'true' && document.querySelector('.meeting-source-row button').textContent.includes('Meet tab')`, "fresh source offer")
      expect(await page.evaluate(`document.activeElement === document.querySelector('.meeting-source-row button')`)).toBe(true)
      expect(await page.evaluate(`${meetingMutations}[1].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "capture", capture_source: "meet-tab", include_mic: true })
      await page.evaluate(`${mic}.click()`)
      await until(page, `${meetingMutations}.length === 3 && ${mic}.textContent.trim() === 'Mic off'`, "fresh offer without mic")
      expect(await page.evaluate(`${meetingMutations}[2].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "capture", capture_source: "meet-tab", include_mic: false })
      await page.evaluate(`window.reportHostCapture('denied')`)
      await until(page, `document.querySelector('.meeting-home')?.textContent.includes('declined')`, "denied host consent")
      expect((await meetingState(page)).text).toContain("Meeting ready")
      await page.evaluate(`document.querySelector('.meeting-record-cta').click()`)
      await until(page, `${meetingMutations}.length === 4 && document.querySelector('.meeting-home')?.textContent.includes('connected computer')`, "same-room retry")
      expect(await page.evaluate(`${meetingMutations}[3].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "retry" })
      await page.evaluate(`${attach}.click()`)
      await inputLink(page, "https://meet.google.com/abc-defg-hij")
      await startTwice(page)
      await until(page, `document.querySelector('.meeting-meter-area')?.textContent.includes('Waiting for admission')`, "joining the ready meeting")
      expect(await page.evaluate(`${meetingMutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.control", "meeting.control", "meeting.control", "meeting.join"])
      expect(await page.evaluate(`${meetingMutations}[4].input`)).toMatchObject({ meeting_id: "meeting_fixture", source: "meet-tab", include_mic: false, speaking_enabled: false })
      expect(await page.evaluate(`!!document.querySelector('.meeting-led--idle') && !document.querySelector('.meeting-live-meter')`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 45_000)
}

test("a silent host stays idle until accepted audio, then a lost track and Retry preserve the room without another Start", async () => {
  const page = await openMeeting(23, 1363, 936)
  try {
    await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "ready to request host capture")
    await startTwice(page)
    await until(page, `document.querySelector('.meeting-home h1')?.textContent === 'Meeting ready'`, "ready host offer")
    await page.evaluate(`window.reportHostCapture('silent')`)
    await until(page, `document.querySelector('.meeting-home')?.textContent.includes('No audio')`, "inline silence")
    await page.evaluate(`document.querySelector('.meeting-record-cta').click()`)
    await until(page, `!!document.querySelector('.meeting-led--idle') && document.querySelector('.meeting-page')?.textContent.includes('No audio')`, "silence is not recording")
    expect(await page.evaluate(`!!document.querySelector('.meeting-live-meter')`)).toBe(false)
    await page.evaluate(`window.reportHostCapture('flowing')`)
    await until(page, `!!document.querySelector('.meeting-live-meter')`, "host accepted samples")
    await page.evaluate(`window.holdHostSnapshot()`)
    await until(page, `!!document.querySelector('.meeting-led--idle') && !document.querySelector('.meeting-live-meter') && document.querySelector('.meeting-alert')?.textContent.includes('Checking audio status')`, "stale host audio expires")
    expect(await page.evaluate(`document.querySelector('.meeting-control-actions .button--danger')?.disabled`)).toBe(false)
    await page.evaluate(`window.releaseHostSnapshot()`)
    await until(page, `!!document.querySelector('.meeting-live-meter') && !document.querySelector('.meeting-alert')`, "current host signal restores the meter")
    await page.evaluate(`document.querySelector('.meeting-control-actions .button--secondary').click()`)
    await until(page, `!document.querySelector('.meeting-live-meter') && document.querySelector('.meeting-control-actions')?.textContent.includes('Resume')`, "paused capture")
    expect(await page.evaluate(`${meetingMutations}[1].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "pause" })
    await page.evaluate(`document.querySelector('.meeting-control-actions .button--secondary').click()`)
    await until(page, `!document.querySelector('.meeting-live-meter') && document.querySelector('.meeting-page')?.textContent.includes('No audio')`, "resume awaits fresh samples")
    expect(await page.evaluate(`${meetingMutations}[2].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "resume" })
    await page.evaluate(`window.reportHostCapture('lost')`)
    await until(page, `!document.querySelector('.meeting-live-meter') && document.querySelector('.meeting-alert')?.textContent.includes('Audio gap')`, "track loss")
    await page.evaluate(`document.querySelector('.meeting-control-actions .button--secondary').click()`)
    await until(page, `document.querySelector('.meeting-page')?.textContent.includes('Not recording')`, "new host consent required")
    expect(await page.evaluate(`${meetingMutations}[3].input`)).toEqual({ request_id: expect.any(String), meeting_id: "meeting_fixture", action: "retry" })
    await page.evaluate(`document.querySelector('.meeting-control-actions .button--danger').click()`)
    await until(page, `!!document.querySelector('.meeting-recap')`, "ended host capture")
    expect(await page.evaluate(`${meetingMutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.control", "meeting.control", "meeting.control", "meeting.leave"])
  } finally {
    await page.close()
  }
}, 45_000)

test("An invalid link starts nothing; correcting it starts and joins once, then Stop ends the fixture meeting", async () => {
  const activePage = await openMeeting(23, 1363, 936)
  try {
    await until(activePage, `!!document.querySelector(".meeting-record-cta:enabled")`, "meeting ready")
    const mutations = meetingMutations
    await activePage.evaluate(`document.querySelector('.meeting-source-row button:last-child').click()`)
    await inputLink(activePage, "https://meet.google.com.attendee.test/abc-defg-hij")
    await startTwice(activePage)
    expect(await activePage.evaluate(mutations)).toEqual([])
    expect(await activePage.evaluate(`document.activeElement.matches(".meeting-link-editor input")`)).toBe(true)
    expect(await activePage.evaluate(`document.querySelector('.meeting-link-editor .field__error')?.textContent`)).toContain("exact HTTPS Meet URL")
    await inputLink(activePage, " abc-defg-hij ")
    await startTwice(activePage)
    await until(activePage, `document.querySelector(".meeting-meter-area")?.textContent.includes("Waiting for admission")`, "waiting for admission")
    expect(await activePage.evaluate(`${mutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.join"])
    expect(await activePage.evaluate(`${mutations}[0].input`)).toEqual({ request_id: expect.any(String) })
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
    expect(await activePage.evaluate(`document.querySelectorAll('.meeting-recap-grid .meeting-entry').length`)).toBe(32)
    expect(await activePage.evaluate(`!!document.querySelector('.engineering')`)).toBe(false)
    expect(await activePage.evaluate(`window.requestLog.filter(r => r.operation === 'meeting.review' && r.input?.meeting_id).length`)).toBe(0)
    await activePage.evaluate(`document.querySelector('.meeting-recap button[aria-label="Review evidence"]').click()`)
    await until(activePage, `!!document.querySelector('.engineering [role=alert]')`, "missing engineering projection")
    expect(await activePage.evaluate(`document.querySelector('.engineering [role=alert]').innerText`)).toContain("No saved evidence")
    await activePage.evaluate(`Array.from(document.querySelectorAll('.meeting-recap button')).find(b=>b.innerText==='Transcript and bookmarks').click()`)
    expect(await activePage.evaluate(`document.querySelectorAll('.meeting-recap-grid .meeting-entry').length`)).toBe(32)
    expect(await activePage.evaluate(`${mutations}.map(x => x.operation)`)).toEqual(["meeting.start", "meeting.join", "meeting.leave"])
  } finally {
    await activePage.close()
  }
}, 45_000)

for (const screen of [27, 114] as const) {
  test(`#${screen} without a reported meeting offers recovery without inferring recording, silence or finalization`, async () => {
    const page = await openMeeting(screen, 1363, 936)
    try {
      await until(page, `window.requestLog.some(row => row.operation === 'meeting.snapshot')`, "read the current meeting")
      for (const width of [1363, 950, 816, 815, 768, 767, 375]) {
        await page.setViewport(width, 816)
        await numberedMeeting(page, screen, width)
        const state = await meetingState(page)
        expect(state.text).toContain("No meeting selected")
        expect(state.text).not.toMatch(/MEETING ENDED|MEETING IN PROGRESS|No speech|No transcript was created|00:00|Export|Copy summary/)
        expect(state.text).toContain("New meeting")
        expect(state.text).toContain("Audio sources")
        expect(state.winOverflowX).toBe(0)
        expect(state.scrollOverflowX).toBe(0)
        expect(await page.evaluate(`document.querySelectorAll('.meeting-page-host [aria-label="Rename meeting"], .meeting-led:not(.meeting-led--idle), .meeting-meter--moving').length`)).toBe(0)
      }
      await page.evaluate(`document.querySelector('.meeting-empty-actions button:first-child').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `!!document.querySelector('.meeting-record-cta')`, "new meeting setup")
      expect(await page.evaluate(`requestLog.filter(row => row.operation === 'meeting.intelligence')`)).toEqual([])
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 45_000)
}

test("Meetings recap (#27) and translation (#113) render truthful states at wide, tablet and phone widths", async () => {
  for (const [width, height] of [[1363, 936], [950, 816], [375, 812]] as const) {
    const recap = await openMeeting(27, width, height, "silent")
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

for (const screen of [25, 26, 114] as const) {
  test(`#${screen} navigation keeps controls available without joining or recording`, async () => {
    const page = await openMeeting(screen, 1363, 936, screen === 114 ? "silent" : undefined)
    try {
      for (const [width, height] of [[1363, 936], [950, 816], [816, 816], [815, 816], [768, 816], [767, 816], [375, 812]] as const) {
        await page.setViewport(width, height)
        await numberedMeeting(page, screen, width)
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

const engineeringPage = async (page: Page, flags = "", width = 1363) => {
  if (width < 768) await page.setMobileViewport(width, 812)
  else await page.setViewport(width, 936)
  await page.setReducedMotion(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&engineering=1&theme=${width < 768 ? "light" : "dark"}&${flags}#screen/23`)
  await numberedMeeting(page, 23, width)
  await until(page, `!!document.querySelector('.meeting-recent') && !!window.engineeringFixture`, "project history", 800)
}
const button = (text: string) => `Array.from(document.querySelectorAll('.engineering button, .engineering-import button, .meeting-bar button, .meeting-recent button')).find(b => b.innerText.trim() === ${JSON.stringify(text)})`
const press = async (page: Page, text: string) => {
  await until(page, `${button(text)}?.disabled === false`, text)
  await page.evaluate(`(() => {const target = ${button(text)}; target.focus(); target.click()})()`)
}
const fill = (page: Page, selector: string, value: string) => page.evaluate(`(() => {
  const field = document.querySelector(${JSON.stringify(selector)})
  field.value = ${JSON.stringify(value)}
  field.dispatchEvent(new Event(field.matches('select') ? 'change' : 'input', { bubbles: true }))
})()`)
const openEngineering = async (page: Page) => {
  await until(page, `!!document.querySelector('.meeting-recent__row:enabled')`, "meeting")
  await page.evaluate(`document.querySelector('.meeting-recent__row').click()`)
  await until(page, `document.querySelectorAll('.engineering-finding').length === 2`, "project findings")
}
const revisions = `${meetingMutations}.map(x=>x.input.action)`
const pick = (page: Page, index: number) => page.evaluate(`document.querySelectorAll('.engineering-finding')[${index}].click()`)
const settledReader = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`)

const checkPrivateQuestion = async (page: Page) => {
  const field = `document.querySelector('.engineering-question input')`
  const fit = await page.evaluate(`(() => {
    const input=${field}, style=getComputedStyle(input), text=getComputedStyle(input, '::placeholder')
    const ctx=document.createElement('canvas').getContext('2d')
    ctx.font=text.fontWeight+' '+text.fontSize+' '+text.fontFamily
    return { label: input.labels[0].innerText.trim(), placeholder: input.placeholder,
      spare: input.clientWidth-parseFloat(style.paddingLeft)-parseFloat(style.paddingRight)-ctx.measureText(input.placeholder).width }
  })()`, decodeRecord)
  expect(fit.label).toBe("Ask privately")
  expect(decodeNumber(fit.spare)).toBeGreaterThanOrEqual(0)
  expect(fit.placeholder).toBe("What changed?")
}

test("Engineering review: the enlarged phone question keeps its visible label and full placeholder", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "", 375)
    await openEngineering(page)
    await page.evaluate(`document.documentElement.style.fontSize='20px'; document.querySelector('.engineering-question input').scrollIntoView({block:'center'})`)
    await settledReader(page)
    await checkPrivateQuestion(page)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.meeting-head button')).filter(b=>b.offsetWidth && (b.offsetWidth<44||b.offsetHeight<44)).map(b=>b.className)`)).toEqual([])
    const captures = process.env.YCODING_MEETING_CAPTURE_DIR
    if (captures) await Bun.write(`${captures}/ask-375-large.png`, Buffer.from(await page.screenshot(), "base64"))
    expect(await page.evaluate(revisions)).toEqual([])
  } finally { await page.close() }
}, 30000)

test("Engineering review: an inspected source without a finding remains readable on reopen", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "inspectedOnly", 375)
    for (const visit of [1, 2]) {
      await page.evaluate(`document.querySelector('.meeting-recent__row:enabled').click()`)
      await until(page, `!!document.querySelector('.engineering')?.innerText.includes('No agreement yet')`, `inspection ${visit}`)
      const text = await page.evaluate(`document.querySelector('[aria-label="Supporting evidence"]').innerText`)
      expect(text).toContain("Inspected sources")
      expect(text).toContain("specs/fields.md:12–13")
      expect(text).toContain("Saved revision · r1")
      expect(text).toContain("Missing dates use UTC.")
      expect(text).not.toMatch(/Cited sources|No evidence reported|current file|live diff/i)
      expect(await page.evaluate(`document.querySelectorAll('.engineering-finding, .engineering-preview').length`)).toBe(0)
      await page.evaluate(`document.querySelector('button[aria-label="Back to meetings"]').click()`)
      await until(page, `!!document.querySelector('.meeting-recent__row:enabled')`, "return to history")
    }
    expect(await page.evaluate(revisions)).toEqual([])
  } finally { await page.close() }
}, 30000)

for (const width of [375, 1363]) test(`Engineering review: cited and other inspected revisions stay distinct at ${width}px`, async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "meetingMedia", width)
    await openEngineering(page)
    const records = (label: string) => `Array.from(document.querySelectorAll('[aria-label="${label}"] .engineering-source')).map(row => row.innerText)`
    const initial = await page.evaluate(records("Inspected sources"))
    expect(initial).toHaveLength(5)
    await fill(page, ".engineering-question input", "Keep my question")
    await pick(page, 0)
    await until(page, `!!${button("Get frame")} && !!${button("Confirm")}`, "only the selected finding and its citations")
    const cited = await page.evaluate(records("Cited sources"))
    const other = await page.evaluate(records("Other inspected sources"))
    expect(cited).toEqual([expect.stringMatching(/contracts\/api.json:4–4[\s\S]*Saved revision · 86b2c94[\s\S]*data_date: optional/)])
    expect(other).toHaveLength(4)
    expect(other).toContainEqual(expect.stringMatching(/contracts\/api.json:4–4[\s\S]*Saved revision · 12dd771[\s\S]*data_date: required/))
    expect(other).toContainEqual(expect.stringMatching(/specs\/fields.md:12–13[\s\S]*Saved revision · r1[\s\S]*Missing dates use UTC/))
    expect(other).toContainEqual(expect.stringMatching(/tests\/calendar.py:1–20[\s\S]*fe1d820[\s\S]*Excerpt unavailable/))
    expect(await page.evaluate(`${button("Confirm")}.disabled`)).toBe(false)
    expect(await page.evaluate(`document.querySelectorAll('article.engineering-source').length`)).toBe(3)
    const captures = process.env.YCODING_MEETING_CAPTURE_DIR
    if (captures) {
      await page.evaluate(`document.querySelector('[aria-label="Other inspected sources"]').scrollIntoView({block:'start'})`)
      await settledReader(page)
      await Bun.write(`${captures}/inspected-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
    }
    await press(page, "All moments")
    await until(page, `!${button("All moments")} && !!${button("Get frame")}`, "unfocused evidence")
    expect(await page.evaluate(records("Inspected sources"))).toEqual(initial)
    expect(await page.evaluate(`document.querySelector('.engineering-question input').value`)).toBe("Keep my question")
    expect(await page.evaluate(`window.requestLog.filter(r => r.operation==='meeting.review' && r.input?.meeting_id).map(r => r.input.finding_id || 'all')`)).toEqual(["all", "api"])
    expect(await page.evaluate(revisions)).toEqual([])
  } finally { await page.close() }
}, 30000)

const mediaRegion = `document.querySelector('.engineering-preview')`
test("Meeting preview: only stopped, finalized, bounded YMinutes selections offer a clip or frame", async () => {
  const page = await browser.openPage()
  try {
    for (const state of ["stopped", "interrupted"]) {
      await engineeringPage(page, `mediaEligibility=${state}`, 375)
      await page.evaluate(`document.querySelector('.meeting-recent__row:enabled').click()`)
      await until(page, `document.querySelectorAll('article.engineering-source').length===9`, "eligible and ineligible moments")
      expect(await page.evaluate(`Array.from(document.querySelectorAll('article.engineering-source [data-reader^="preview:"]')).map(node=>node.dataset.reader)`)).toEqual(state === "stopped" ? ["preview:boundary", "preview:visual"] : [])
      expect(await page.evaluate(revisions)).toEqual([])
    }
  } finally { await page.close() }
}, 30000)

const mediaCounts = `window.mediaCounts`
const tap = async (page: Page, expression: string) => {
  await page.evaluate(`${expression}.scrollIntoView({block:'center',inline:'nearest'})`)
  await settledReader(page)
  const point = await page.evaluate(`(() => {
    const node = ${expression}, box = node.getBoundingClientRect()
    const x = box.left + box.width/2, y = box.top + box.height/2
    return { x, y, reachable: node.contains(document.elementFromPoint(x,y)), width: box.width, height: box.height }
  })()`, decodeRecord)
  expect(point.reachable).toBe(true)
  expect(decodeNumber(point.width)).toBeGreaterThanOrEqual(44)
  expect(decodeNumber(point.height)).toBeGreaterThanOrEqual(44)
  await page.touch("touchStart", decodeNumber(point.x), decodeNumber(point.y))
  await page.touch("touchEnd")
}

test("#24 the read-only question has a 44px phone target and a blank tap sends nothing", async () => {
  const page = await browser.openPage()
  try {
    await page.setMobileViewport(375, 812)
    await page.setReducedMotion(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded#screen/24`)
    await numberedMeeting(page, 24, 375)
    const send = `document.querySelector('.meeting-ask button[type=submit][aria-label="Send read-only question"]')`
    expect(await page.evaluate(`[matchMedia('(pointer:coarse)').matches, document.querySelector('.meeting-ask input').value, ${send}.disabled]`)).toEqual([true, "", false])
    await page.evaluate(`window.questionSubmits = 0; ${send}.form.addEventListener('submit', event => { if (event.isTrusted && event.submitter === ${send}) questionSubmits++ })`)
    await tap(page, send)
    await until(page, `window.questionSubmits === 1`, "one read-only form submission")
    await settledReader(page)
    expect(await page.evaluate(`(() => {
      const button = ${send}, box = button.getBoundingClientRect()
      return [[-21,0],[21,0],[0,-21],[0,21]].every(([dx,dy]) => button.contains(document.elementFromPoint(box.left + box.width/2 + dx, box.top + box.height/2 + dy)))
    })()`)).toBe(true)
    expect(await page.evaluate(`[location.hash, window.questionSubmits, !!document.querySelector('.meeting-answer'), window.remoteMutationReport()]`)).toEqual(["#screen/24", 1, false, []])
  } finally { await page.close() }
}, 30000)

const mediaReview = async (page: Page, width: number, flags = "") => {
  await engineeringPage(page, ["meetingMedia", width < 768 && "macWave", flags].filter(Boolean).join("&"), width)
  await openEngineering(page)
  await pick(page, 0)
  await until(page, `!!document.querySelector('.engineering[aria-busy=false] .engineering-finding[aria-pressed=true]') && !!${button("Get clip")} && !!${button("Get frame")} && !!${button("All moments")}`, "media choices for selected finding")
  await settledReader(page)
  await page.evaluate(`(() => {
    const counts = window.mediaCounts = {created:0, released:0, played:0}
    const create = URL.createObjectURL, release = URL.revokeObjectURL
    URL.createObjectURL = blob => { counts.created++; window.previewMime = blob.type; return create(blob) }
    URL.revokeObjectURL = url => { counts.released++; release(url) }
    document.addEventListener('play', event => { if (event.target.closest('.engineering-preview')) counts.played++ }, true)
  })()`)
  expect(await page.evaluate(revisions)).toEqual([])
  expect(await page.evaluate(`Array.from(document.querySelectorAll('article.engineering-source')).map(row => Array.from(row.querySelectorAll('button')).map(button => button.innerText.trim()))`)).toEqual([["Correct", "Get clip"], ["Correct", "Get frame"], ["Correct"]])
}

test("Meeting preview: switching computers on the phone releases the frame and never sends private evidence to the new workspace", async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, 375, "machines=distinct")
    await fill(page, ".engineering-question input", "Private Studio question")
    await tap(page, button("Get frame"))
    await until(page, `${mediaRegion}?.querySelector('img')?.naturalWidth === 640`, "verified frame on Studio Mac")
    const scope = `[providerAuthState().activeDeviceID, providerAuthState().selectedWorkspaceID]`
    expect(await page.evaluate(scope)).toEqual(["dev_studio", "workspace_fixture"])
    expect(await page.evaluate(`document.querySelector('.engineering-question input').value`)).toBe("Private Studio question")
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 1, released: 0, played: 0 })
    await page.evaluate(`window.remoteConnect('dev_laptop')`)
    await until(page, `providerAuthState().activeDeviceID === 'dev_laptop' && providerAuthState().transport.kind === 'open' && providerAuthState().selectedWorkspaceID === 'workspace_laptop'`, "different computer and workspace")
    await settledReader(page)
    expect(await page.evaluate(`!!document.querySelector('.engineering, .engineering-preview, [aria-label="Linked meeting"]')`)).toBe(false)
    expect(await page.evaluate(`document.body.innerText`)).not.toMatch(/data_date|Private Studio question/)
    expect(await page.evaluate(`JSON.stringify([localStorage, sessionStorage, window.requestLog]).includes('Private Studio question')`)).toBe(false)
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 1, released: 1, played: 0 })
    expect(await page.evaluate(`window.remoteDeviceRequests.filter(r => r.operation === 'meeting.revise').map(r => r.deviceID)`)).toEqual(["dev_studio"])
    expect(await page.evaluate(`window.remoteDeviceRequests.filter(r => r.deviceID === 'dev_laptop' && ['meeting.intelligence','meeting.review'].includes(r.operation))`)).toEqual([])
    expect(await page.evaluate(revisions)).toEqual(["frame"])
  } finally { await page.close() }
}, 30000)

for (const width of [1363, 375]) test(`Meeting preview: one verified item, explicit playback, focus return and no persistent media at ${width}px`, async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, width)
    await fill(page, ".engineering-question input", "My question stays here")
    await page.evaluate(`${button("Get clip")}.scrollIntoView({block:'center'}); ${button("Get clip")}.focus()`)
    const top = `Math.round(${button("Get clip")}.getBoundingClientRect().top)`
    const before = await page.evaluate(top)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await page.evaluate(`${button("Get clip")}.click()`)
    expect(await page.evaluate(`${meetingMutations}.map(r => r.input)`)).toEqual([{ action: "clip", segment_id: "line-0", session_id: "ses_fixture", revision: "1", preview: true, request_id: expect.any(String), meeting_id: "meeting_fixture" }])
    await until(page, `!!${mediaRegion}?.querySelector('audio[controls]')`, "verified audio")
    expect(await page.evaluate("window.previewMime")).toBe(width < 768 ? "audio/x-wav" : "audio/wav")
    const audio = `${mediaRegion}.querySelector('audio')`
    expect(await page.evaluate(`(() => {const node=${audio}; return [node.paused, node.autoplay, node.disableRemotePlayback, node.src.startsWith('blob:'), node.controlsList.contains('nodownload')]})()`)).toEqual([true, false, true, true, true])
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 1, released: 0, played: 0 })
    await settledReader(page)
    expect(await page.evaluate(top)).toBe(before)
    expect(await page.evaluate(`document.activeElement===${button("Get clip")}`)).toBe(true)
    await page.evaluate(`window.oldAudio = ${audio}; oldAudio.muted=true; oldAudio.play()`)
    await until(page, `!oldAudio.paused && mediaCounts.played===1`, "explicit playback")
    await page.evaluate(`engineeringFixture.holdMedia(); ${button("Get frame")}.scrollIntoView({block:'center'}); ${button("Get frame")}.focus({preventScroll:true})`)
    await settledReader(page)
    const framePosition = `(() => {
      const trigger=${button("Get frame")}, top=trigger.getBoundingClientRect().top
      return [Math.round(top),Math.round(top-trigger.closest('section').getBoundingClientRect().top),document.activeElement===trigger]
    })()`
    const frameBefore = await page.evaluate(framePosition)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!!${button("Cancel preview")}`, "loading the replacement frame")
    await settledReader(page)
    expect(await page.evaluate(framePosition)).toEqual(frameBefore)
    await page.evaluate(`engineeringFixture.releaseMedia()`)
    await until(page, `${mediaRegion}?.querySelector('img')?.naturalWidth === 640`, "verified image")
    await settledReader(page)
    expect(await page.evaluate(framePosition)).toEqual(frameBefore)
    expect(await page.evaluate(`[oldAudio.paused, oldAudio.hasAttribute('src'), ${mediaRegion}.querySelector('img').src.startsWith('blob:')]`)).toEqual([true, false, true])
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 2, released: 1, played: 1 })
    await page.evaluate(`document.documentElement.style.fontSize='20px'; ${mediaRegion}.scrollIntoView({block:'center'})`)
    await settledReader(page)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.engineering,.engineering-pair > section,.engineering-source,.engineering-preview')).filter(el=>el.scrollWidth>el.clientWidth+1).length`)).toBe(0)
    const captures = process.env.YCODING_MEETING_CAPTURE_DIR
    if (captures) await Bun.write(`${captures}/frame-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
    await page.evaluate(`${button("Close preview")}.focus()`)
    await page.pressEscape()
    expect(await page.evaluate(`[!${mediaRegion},document.activeElement===${button("Get frame")},document.querySelector('.engineering-question input').value]`)).toEqual([true, true, "My question stays here"])
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 2, released: 2, played: 1 })
    expect(await page.evaluate(`JSON.stringify([localStorage,sessionStorage,window.requestLog]).includes('blob:')`)).toBe(false)
    expect(await page.evaluate(revisions)).toEqual(["clip", "frame"])
  } finally { await page.close() }
}, 40000)

test("Meeting preview: phone taps cancel a transfer, recover a decoder failure and release the frame on close", async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, 375)
    await page.evaluate(`engineeringFixture.holdMedia()`)
    await tap(page, button("Get clip"))
    await until(page, `!!${button("Cancel preview")}`, "tap to cancel")
    await tap(page, button("Cancel preview"))
    await until(page, `!${mediaRegion} && engineeringFixture.mediaAborts()===1`, "touch cancellation")
    await page.evaluate(`engineeringFixture.releaseMedia(); engineeringFixture.media('undecodable')`)
    await tap(page, button("Get frame"))
    await until(page, `${mediaRegion}?.querySelector('[role=alert]')?.innerText.includes('could not open')`, "browser refused broken image")
    expect(await page.evaluate(`[${mediaCounts}, !!${mediaRegion}.querySelector('img')]`)).toEqual([{ created: 1, released: 1, played: 0 }, false])
    await page.evaluate(`engineeringFixture.media('ready')`)
    await tap(page, button("Retry preview"))
    await until(page, `${mediaRegion}?.querySelector('img')?.naturalWidth===640`, "recovered image")
    await tap(page, button("Close preview"))
    await until(page, `!${mediaRegion}`, "closed image")
    expect(await page.evaluate(`[document.activeElement===${button("Get frame")},${mediaCounts},${revisions}]`)).toEqual([true, { created: 2, released: 2, played: 0 }, ["clip", "frame", "frame"]])
  } finally { await page.close() }
}, 40000)

test("Meeting preview: closing, switching, disconnecting or navigating cancels pending bytes and drops late replies", async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, 375)
    for (const [index, action] of ["close", "switch", "disconnect", "navigate"].entries()) {
      await page.evaluate(`engineeringFixture.holdMedia()`)
      await press(page, "Get clip")
      expect(await page.evaluate(`${meetingMutations}.at(-1).input.preview`)).toBe(true)
      await until(page, `!!${button("Cancel preview")}`, "cancellable preview")
      if (action === "close") await press(page, "Cancel preview")
      if (action === "switch") await pick(page, 1)
      if (action === "disconnect") await page.evaluate(`remoteDisconnect()`)
      if (action === "navigate") await page.evaluate(`document.querySelector('[aria-label="Back to meetings"]').click()`)
      await until(page, `!${mediaRegion} && engineeringFixture.mediaAborts() === ${index + 1}`, `aborted on ${action}`)
      await page.evaluate(`engineeringFixture.releaseMedia()`)
      if (action === "switch") {
        await until(page, `!!${button("All moments")} && document.querySelectorAll('article.engineering-source').length===1`, "other finding")
        await pick(page, 0)
      }
      if (action !== "navigate") await until(page, `${button("Get clip")}?.disabled===false`, "media available on explicit request")
      await settledReader(page)
      expect(await page.evaluate(mediaCounts)).toEqual({ created: 0, released: 0, played: 0 })
      expect(await page.evaluate(revisions)).toEqual(Array(index + 1).fill("clip"))
    }
  } finally { await page.close() }
}, 40000)

test("Meeting preview: transcript navigation stops playback, keeps the selected finding and never reopens media", async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, 375)
    await fill(page, ".engineering-question input", "Private follow-up")
    await page.evaluate(`${button("Get clip")}.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!!${mediaRegion}?.querySelector('audio')`, "playable clip")
    await page.evaluate(`window.clip = ${mediaRegion}.querySelector('audio'); clip.muted = true; clip.play()`)
    await until(page, `!clip.paused && mediaCounts.played===1`, "explicit playback before navigation")
    const toggle = `document.querySelector('.meeting-recap-switch')`
    await page.evaluate(`${toggle}.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!!document.querySelector('.meeting-recap-grid') && !${mediaRegion}`, "transcript instead of preview")
    expect(await page.evaluate(`[clip.paused, clip.hasAttribute('src'), document.activeElement===${toggle}, ${mediaCounts}]`)).toEqual([true, false, true, { created: 1, released: 1, played: 1 }])
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!!${button("Get frame")} && !!document.querySelector('.engineering-finding[aria-pressed=true]')`, "return to evidence")
    await settledReader(page)
    expect(await page.evaluate(`[!!${mediaRegion},document.querySelector('.engineering-question input').value,${revisions}]`)).toEqual([false, "Private follow-up", ["clip"]])
  } finally { await page.close() }
}, 30000)

test("Meeting audience and timed evidence respect a 24px minimum font on a phone and a wide screen", async () => {
  const profile = mkdtempSync(join(tmpdir(), "ycoding-meeting-text-"))
  mkdirSync(join(profile, "Default"))
  writeFileSync(join(profile, "Default", "Preferences"), JSON.stringify({ webkit: { webprefs: { minimum_font_size: 24, minimum_logical_font_size: 24 } } }))
  const large = await launchBrowser(chrome, 1363, 936, { profile })
  try {
    for (const width of [320, 375, 1363]) {
      const page = await large.openPage()
      try {
        await engineeringPage(page, "privateTranslation&meetingMedia", width)
        await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "ready to attach a link")
        await page.evaluate(`${linkButton}.click()`)
        await inputLink(page, "abc-defg-hij")
        await page.evaluate(`${doneButton}.click()`)
        await settledReader(page)
        const cramped = (selectors: string) => page.evaluate(`Array.from(document.querySelectorAll(${JSON.stringify(selectors)})).filter(el=>el.offsetWidth && (el.scrollWidth>el.clientWidth+1 || el.scrollHeight>el.clientHeight+1 || parseFloat(getComputedStyle(el).lineHeight)<parseFloat(getComputedStyle(el).fontSize))).map(el=>el.className||el.tagName)`)
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.meeting-audience .meeting-meta')).fontSize`)).toBe("24px")
        expect(await cramped(".meeting-audience span")).toEqual([])
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.meeting-audience select')).appearance`)).toBe("base-select")
        await openEngineering(page)
        await pick(page, 0)
        await press(page, "Get frame")
        await until(page, `${mediaRegion}?.querySelector('img')?.naturalWidth===640`, "frame and timed wording")
        await settledReader(page)
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.engineering-source p')).fontSize`)).toBe("24px")
        await checkPrivateQuestion(page)
        expect(await cramped(".meeting-recap-switch, .engineering-source p, .engineering .meeting-meta, .engineering-source pre, .engineering-preview button, .engineering-finding")).toEqual([])
        expect(await page.evaluate(`document.documentElement.scrollWidth-innerWidth`)).toBeLessThanOrEqual(0)
      } finally { await page.close() }
    }
  } finally { await large.close(); rmSync(profile, { recursive: true, force: true }) }
}, 60000)

test("Meeting preview: reject corrupt or stale media in place, release verified bytes on refresh, reconnect, correction and loss of access", async () => {
  const page = await browser.openPage()
  try {
    await mediaReview(page, 1363)
    for (const [index, fault] of ["stale", "mime", "digest"].entries()) {
      await page.evaluate(`engineeringFixture.media('${fault}')`)
      await press(page, "Get frame")
      expect(await page.evaluate(`${meetingMutations}.length`)).toBe(index + 1)
      expect(await page.evaluate(`${meetingMutations}.at(-1).input.revision`)).toBe("1")
      await until(page, `!!${mediaRegion}?.querySelector('[role=alert]')`, `rejected ${fault}`)
      expect(await page.evaluate(`!!${mediaRegion}.querySelector('img,audio')`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('.engineering').innerText`)).toContain("ไม่บังคับ data_date")
      expect(await page.evaluate(`${button("Confirm")}.disabled`)).toBe(false)
    }
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 0, released: 0, played: 0 })
    await page.evaluate(`engineeringFixture.media('ready')`)
    for (const [index, action] of ["refresh", "disconnect", "correct"].entries()) {
      await press(page, index === 0 ? "Retry preview" : "Get frame")
      await until(page, `${mediaRegion}?.querySelector('img')?.naturalWidth === 640`, "verified frame")
      if (action === "refresh") await press(page, "Refresh")
      if (action === "disconnect") await page.evaluate(`remoteDisconnect()`)
      if (action === "correct") await press(page, "Correct")
      await until(page, `!${mediaRegion} && mediaCounts.released===${index + 1}`, `discarded on ${action}`)
      if (action !== "correct") await until(page, `${button("Get frame")}?.disabled===false`, "restored text")
    }
    await fill(page, "article textarea", "ถอนข้อเสนอ")
    await press(page, "Save correction")
    await until(page, `document.querySelector('.engineering')?.innerText.includes('Corrected source')`, "revision advanced")
    await press(page, "Get clip")
    await until(page, `!!${mediaRegion}?.querySelector('audio')`, "new revision")
    expect(await page.evaluate(`${meetingMutations}.at(-1).input.revision`)).toBe("2")
    await page.evaluate(`engineeringFixture.read('denied')`)
    await press(page, "Refresh")
    await until(page, `!document.querySelector('.engineering') && document.querySelector('.meeting-surface').innerText.includes('Meeting access revoked')`, "revoked review")
    expect(await page.evaluate(mediaCounts)).toEqual({ created: 4, released: 4, played: 0 })
    expect(await page.evaluate(revisions)).toEqual(["frame", "frame", "frame", "frame", "frame", "frame", "correct", "clip"])
  } finally { await page.close() }
}, 40000)

test("Meeting audience: touch and keyboard choose a visible private participant, not tab capture", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "privateTranslation", 375)
    await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "capture ready")
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.meeting-source-row button')).filter(b=>b.offsetWidth<44 || b.offsetHeight<44).map(b=>b.innerText)`)).toEqual([])
    await tap(page, linkButton)
    await until(page, `!!${doneButton}`, "Meet link entry")
    await inputLink(page, "abc-defg-hij")
    await tap(page, doneButton)
    const picker = `document.querySelector('.meeting-audience select')`
    await until(page, `!!${picker}`, "participant choices")
    await tap(page, picker)
    await until(page, `${picker}.matches(':open')`, "picker opened")
    expect(await page.evaluate(`Array.from(${picker}.options).filter(o=>!o.disabled).map(o=>o.value)`)).toEqual(["private"])
    await page.pressEscape()
    await until(page, `${picker}?.matches(':open') === false`, "dismissed without selection, still on Meeting home")
    expect(await page.evaluate(`[document.activeElement===${picker},${picker}.value,document.querySelector('.meeting-record-cta').disabled,${meetingMutations}]`)).toEqual([true, "when-addressed", true, []])
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `${picker}.matches(':open')`, "keyboard picker opened")
    await page.pressKey("Home", "Home", 36)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `${picker}.value==='private' && !${picker}.matches(':open')`, "private choice")
    expect(await page.evaluate(`document.querySelector('.meeting-audience').innerText`)).toContain("Visible Meet participant · Room speech off")
    expect(await page.evaluate(`document.querySelector('.meeting-home__hero > [role=status]').innerText`)).not.toContain("Meet tab only")
    expect(await page.evaluate(`getComputedStyle(${picker}).alignItems`)).toBe("center")
    expect(await page.evaluate(meetingMutations)).toEqual([])
    await tap(page, `document.querySelector('.meeting-record-cta')`)
    await until(page, `${meetingMutations}.length===2`, "one participant admission")
    expect(await page.evaluate(`${meetingMutations}.map(x=>x.operation)`)).toEqual(["meeting.start", "meeting.join"])
    expect(await page.evaluate(`${meetingMutations}[1].input`)).toMatchObject({ mode: "private", speaking_enabled: false })
  } finally { await page.close() }
}, 40000)

test("Meeting audience: translation cannot join publicly, Copilot is explicit and sharing a tab does not join", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "privateTranslation", 375)
    await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "ready to share")
    await page.evaluate(`${linkButton}.click()`)
    await inputLink(page, "abc-defg-hij")
    await page.evaluate(`${doneButton}.click()`)
    expect(await page.evaluate(`document.querySelector('.meeting-record-cta').disabled`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.meeting-home').innerText`)).toMatch(/Copilot[\s\S]*speech profile/)
    await startTwice(page)
    expect(await page.evaluate(meetingMutations)).toEqual([])
    await fill(page, '.meeting-home select[aria-label="Participation"]', "private")
    await startTwice(page)
    await until(page, `document.querySelector('.meeting-page')?.innerText.includes('Private Copilot')`, "Copilot room")
    expect(await page.evaluate(`${meetingMutations}.map(r=>r.operation)`)).toEqual(["meeting.start", "meeting.join"])
    expect(await page.evaluate(`${meetingMutations}[1].input`)).toMatchObject({ mode: "private", speaking_enabled: false })
    expect(await page.evaluate(`${meetingMutations}[0].input`)).toEqual({ request_id: expect.any(String) })
    await engineeringPage(page, "privateTranslation")
    await until(page, `!!document.querySelector('.meeting-record-cta:enabled')`, "private capture")
    await startTwice(page)
    await until(page, `${meetingMutations}.length===1`, "single host offer")
    expect(await page.evaluate(meetingMutations)).toEqual([{ operation: "meeting.start", input: { request_id: expect.any(String), capture_source: "meet-tab", include_mic: false } }])
  } finally { await page.close() }
}, 35000)

for (const state of ["interrupted", "stopping"]) test(`Engineering passive recovery · ${state} uses the original Session and does not replay on reconnect`, async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, `passive=${state}`)
    await until(page, `!!document.querySelector('.meeting-recent__row:enabled')`, "recoverable passive recording")
    await page.evaluate(`document.querySelector('.meeting-recent__row').click(); engineeringFixture.unknown('passive-stop')`)
    await press(page, "Recover passive capture")
    await until(page, `document.querySelector('.engineering')?.innerText.includes('Reply lost')`, "uncertain stop")
    await page.evaluate(`remoteDisconnect()`)
    await until(page, `document.querySelector('.meeting-surface')?.innerText.includes('Reconnect')`, "read-only recovery")
    await until(page, `${button("Recover passive capture")}?.disabled === false`, "explicit recovery available")
    expect(await page.evaluate(revisions)).toEqual(["passive-stop"])
    await press(page, "Recover passive capture")
    await until(page, `document.querySelectorAll('.engineering-finding').length === 2`, "saved recording")
    expect(await page.evaluate(`${meetingMutations}.map(r=>[r.input.meeting_id,r.input.session_id])`)).toEqual(Array(2).fill(["meet_passive_fixture", "ses_original"]))
    expect(await page.evaluate(`${meetingMutations}[0].input.request_id === ${meetingMutations}[1].input.request_id`)).toBe(true)
  } finally { await page.close() }
}, 30000)

test("Engineering recovery: loading is not empty, stale citations disable actions and denied access clears private evidence", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "holdMeetings")
    await until(page, `document.querySelector('.meeting-recent').innerText.includes('Loading meetings')`, "history progress", 80)
    expect(await page.evaluate(`document.querySelector('.meeting-recent').innerText`)).not.toContain("No recent meetings")
    await page.evaluate(`engineeringFixture.release()`)
    await openEngineering(page)
    expect(await page.evaluate(`!!document.querySelector('.meeting-recap-grid')`)).toBe(false)
    await pick(page, 0)
    await until(page, `!!${button("Confirm")}`, "reviewable finding")
    expect(await page.evaluate(`document.querySelector('.engineering-pair').innerText`)).toContain("source-A")
    for (const mode of ["failed", "stale", "missing"]) {
      await page.evaluate(`engineeringFixture.read('${mode}')`)
      await press(page, "Refresh")
      await until(page, `!!document.querySelector('.engineering [role=alert]') && ${button("Refresh")}?.disabled === false`, `${mode} read`)
      expect(await page.evaluate(`!!${button("Confirm")} && !${button("Confirm")}.disabled`)).toBe(false)
    }
    await page.evaluate(`engineeringFixture.read('ready')`)
    await press(page, "Refresh")
    await until(page, `${button("Confirm")}?.disabled === false`, "fresh finding")
    await page.evaluate(`engineeringFixture.read('denied')`)
    await press(page, "Refresh")
    await until(page, `document.querySelector('.meeting-surface').innerText.includes('Meeting access revoked')`, "revocation")
    expect(await page.evaluate(`document.querySelector('.meeting-surface').textContent`)).not.toMatch(/data_date|optional|เขตเวลา|contracts\/api/)
    expect(await page.evaluate(revisions)).toEqual([])
  } finally { await page.close() }
}, 35000)

test("Engineering review: previous work never substitutes for reconfirming the current evidence and drafting a new Session", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "", 375)
    await page.evaluate(`(async () => {
      const { createMeetingWorkspace } = await import('/src/remote/meeting.ts')
      const { EvidenceReview } = await import('/src/remote/ui/meeting-engineering.tsx')
      const scope = { deviceID:'dev_studio', generation:1 }, workspaceID = 'workspace_fixture'
      const source = { id:'ref', path:'test.py', first_line:1, last_line:1, revision:'new' }
      const row = window.workFinding = { kind:'task', revision:'r2', acceptance:'Test invalid timezone', citations:[source],
        finding:{id:'task', status:'unconfirmed', text:'Validate time zones', segment_ids:['s']}, work_state:'previous', work_session:'ses_old' }
      const calls = window.workCalls = []
      const desk = createMeetingWorkspace({hasMatchingContract:()=>true, request:async (_,operation,{input,workspaceID:target})=>{
        if (target!==workspaceID || input.meeting_id!=='demo' || (input.finding_id && input.finding_id!=='task')) throw Error('Unexpected review target')
        if (operation==='meeting.review') return {status:'ok',value:{cards:[{meeting:{meeting_id:'demo',title:'Review',status:'stopped',created_at:'today',updated_at:'today'},source:'YMinutes',coverage:'Full',unresolved:1,revision:'v2'}],
          moments:[{segment:{id:'s',text:'เพิ่ม tests'},revision:2,sequence:1,finalised:true}],sources:[source],conclusions:[row]}}
        calls.push([operation,input])
        if (operation!=='meeting.revise' || input.finding_id!=='task') throw Error('Unexpected operation')
        if (input.action==='confirm' && input.revision==='r2') {row.finding.status='confirmed';row.revision='r3'}
        else if (input.action==='draft' && input.revision==='r3') {row.work_session='ses_new';row.work_state='draft';row.revision='r4'}
        else throw Error('Unexpected handoff')
        return {status:'ok',value:{meeting_id:'demo',state:input.action}}
      }},()=>scope)
      const owner = {scope,workspaceID,desk,connected:true,device:'Studio Mac',project:'YCoding'}
      document.querySelector('.meeting-surface').append(EvidenceReview({owner,meetingID:'demo',openSession:id=>calls.push(['open',id])}))
    })()`)
    await until(page, `!!document.querySelector('.engineering-finding:enabled')`, "revised finding")
    await pick(page, 0)
    await until(page, `!!${button("Confirm")}`, "unconfirmed revision")
    const controls = `Array.from(document.querySelectorAll('.engineering-detail button:enabled')).map(b=>b.innerText.trim())`
    expect(await page.evaluate(controls)).toEqual(["Confirm", "Reject", "Open previous work"])
    await press(page, "Open previous work")
    expect(await page.evaluate(`workCalls`)).toEqual([["open", "ses_old"]])
    await press(page, "Confirm")
    await until(page, `!!${button("Draft new task")}`, "confirmed current evidence")
    const source = { id: "ref", path: "test.py", first_line: 1, last_line: 1, revision: "new" }
    for (const change of [{ acceptance: " " }, { stale_reason: "Corrected" }, { citations: [{ ...source, issue: "Unavailable" }] }, { citations: [{ ...source, revision: "old" }] }, { citations: [{ ...source, path: "other.py" }] }, { citations: [{ ...source, last_line: 2 }] }, { work_session: "invalid" }]) {
      await page.evaluate(`Object.assign(workFinding,{acceptance:'Test invalid timezone',stale_reason:undefined,citations:[${JSON.stringify(source)}],work_session:'ses_old'},${JSON.stringify(change)})`)
      await press(page, "Refresh")
      await until(page, `${button("Refresh")}?.disabled===false`, "current work guards")
      expect(await page.evaluate(controls)).not.toContain("Draft new task")
      expect(await page.evaluate(controls)).not.toContain("Start implementation")
    }
    await page.evaluate(`workFinding.work_session='ses_old'`)
    await press(page, "Refresh")
    await press(page, "Draft new task")
    await until(page, `!!${button("Start implementation")}`, "new draft, not started")
    expect(await page.evaluate(controls)).toEqual(["Reject", "Open work · draft", "Start implementation"])
    await press(page, "Open work · draft")
    expect(await page.evaluate(`workCalls`)).toEqual([["open", "ses_old"],
      ["meeting.revise", { action: "confirm", meeting_id: "demo", finding_id: "task", revision: "r2", request_id: expect.any(String) }],
      ["meeting.revise", { action: "draft", meeting_id: "demo", finding_id: "task", revision: "r3", request_id: expect.any(String) }],
      ["open", "ses_new"]])
  } finally { await page.close() }
}, 30000)

for (const width of [375, 1363]) test(`Engineering review: previous work opens separately from a fresh draft after reconfirmation at ${width}px`, async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "", width)
    await openEngineering(page)
    await fill(page, ".engineering-question input", "Keep the new scope")
    await pick(page, 1)
    await press(page, "Confirm")
    await press(page, "Draft task")
    await until(page, `!!${button("Open work · draft")}`, "original draft")
    await page.evaluate(`engineeringFixture.state('completed')`)
    await press(page, "Refresh")
    const detail = `document.querySelector('.engineering-detail')`
    await until(page, `${detail}?.innerText.includes('Shell exit 1')`, "original work results")
    expect(await page.evaluate(`${detail}.innerText`)).not.toMatch(/Draft task|Start implementation/)
    await page.evaluate(`engineeringFixture.state('previous')`)
    await press(page, "Refresh")
    await until(page, `${button("Refresh")}?.disabled===false && document.querySelector('.engineering-finding[aria-pressed=true]')?.innerText.toLowerCase().includes('previous')`, "previous link on the confirmed revision")
    await settledReader(page)
    expect(await page.evaluate(`${detail}.innerText`)).not.toMatch(/Shell exit|Linked work changes|Start implementation/)
    expect(await page.evaluate(`Array.from(${detail}.querySelectorAll('button:enabled')).map(b=>b.innerText.trim()).sort()`)).toEqual(["Draft new task", "Open previous work", "Reject"])
    expect(await page.evaluate(`${detail}.innerText`)).toContain("earlier evidence")
    expect(await page.evaluate(`Array.from(${detail}.querySelectorAll('button')).filter(b=>b.scrollWidth>b.clientWidth+1 || b.scrollHeight>b.clientHeight+1).length`)).toBe(0)
    const captures = process.env.YCODING_MEETING_CAPTURE_DIR
    if (captures) {
      await page.evaluate(`${detail}.scrollIntoView({block:'center'})`)
      await settledReader(page)
      await Bun.write(`${captures}/previous-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
    }
    if (width < 768) await tap(page, button("Open previous work"))
    else {
      await page.evaluate(`${button("Open previous work")}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
    }
    const editor = width < 768 ? '.phone[data-phone-screen="focus"] .phone-compose textarea[aria-label="Message YCoding"]' : '.composer-resident textarea'
    await until(page, `providerAuthState().view?.id==='ses_linked' && !!document.querySelector('${editor}')?.getClientRects().length`, "original work Session")
    expect(await page.evaluate(`[new URLSearchParams(location.search).get('session_id'), providerAuthState().activeSessionID, !!document.querySelector('.meeting-page-host')]`)).toEqual(["ses_linked", "ses_linked", false])
    if (width < 768) {
      const back = `[...document.querySelectorAll('.phone button')].find(b => (b.ariaLabel || b.innerText.trim()) === 'Back to meeting')`
      await until(page, `${back}?.disabled === false`, "phone return from linked work")
      await tap(page, back)
    } else await press(page, "Back to meeting")
    await until(page, `!!${button("Open previous work")}`, "previous work after returning")
    expect(await page.evaluate(`document.querySelector('.meeting-page-host[data-meeting-screen=recap] .engineering-finding[aria-pressed=true]')?.innerText`)).toContain("Validate time zones")
    expect(await page.evaluate(`[...document.querySelectorAll('article.engineering-source p:first-of-type')].map(p=>p.innerText)`)).toEqual(["เพิ่ม tests for invalid timezone"])
    expect(await page.evaluate(`document.querySelector('.engineering-question input').value`)).toBe("Keep the new scope")
    expect(await page.evaluate(revisions)).toEqual(["confirm", "draft"])
    await page.evaluate(`engineeringFixture.unknown('draft')`)
    await press(page, "Draft new task")
    await until(page, `document.querySelector('.engineering')?.innerText.includes('Reply lost')`, "fresh draft outcome held for review")
    expect(await page.evaluate(`${meetingMutations}.at(-1).input`)).toEqual({ action: "draft", meeting_id: "meeting_fixture", finding_id: "task", revision: "t2", request_id: expect.any(String) })
    expect(await page.evaluate(`${meetingMutations}[1].input.request_id !== ${meetingMutations}[2].input.request_id`)).toBe(true)
    expect(await page.evaluate(`!!${button("Draft new task")}?.disabled && !${button("Start implementation")}`)).toBe(true)
    await press(page, "Refresh")
    await until(page, `${button("Draft new task")}?.disabled===false`, "fresh read without replay")
    expect(await page.evaluate(revisions)).toEqual(["confirm", "draft", "draft"])
  } finally { await page.close() }
}, 40000)

test("Engineering review: unavailable work cannot be opened, replaced or started even if a Session ID remains", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "", 375)
    await openEngineering(page)
    await pick(page, 1)
    await press(page, "Confirm")
    await press(page, "Draft task")
    await until(page, `!!${button("Open work · draft")}`, "linked draft")
    await page.evaluate(`engineeringFixture.state('unavailable')`)
    await press(page, "Refresh")
    await until(page, `document.querySelector('.engineering-detail')?.innerText.includes('Linked work is unavailable')`, "access warning")
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.engineering-detail button:enabled')).map(b=>b.innerText.trim())`)).toEqual(["Reject"])
    expect(await page.evaluate(revisions)).toEqual(["confirm", "draft"])
  } finally { await page.close() }
}, 30000)

test("Engineering recovery: explicit refresh, one reviewed draft, linked Session, return to evidence and verification", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page)
    await openEngineering(page)
    await fill(page, ".engineering-question input", "Only my project")
    await pick(page, 1)
    await page.evaluate(`engineeringFixture.unknown('confirm')`)
    await press(page, "Confirm")
    await until(page, `document.querySelector('.engineering')?.innerText.includes('Reply lost')`, "unknown outcome")
    expect(await page.evaluate(`!!${button("Confirm")} && !${button("Confirm")}.disabled`)).toBe(false)
    await press(page, "Refresh")
    await press(page, "Confirm")
    await press(page, "Draft task")
    await until(page, `!!${button("Open work · draft")}`, "work link")
    expect(await page.evaluate(`${meetingMutations}[0].input.request_id === ${meetingMutations}[1].input.request_id`)).toBe(true)
    await page.evaluate(`remoteDisconnect()`)
    await until(page, `document.querySelector('.meeting-surface')?.innerText.includes('Reconnect')`, "connection loss")
    await press(page, "Open work · draft")
    await until(page, `!document.querySelector('.app--audio') && providerAuthState().view?.id === 'ses_linked' && !!document.querySelector('.composer-resident textarea')`, "actual private Session")
    expect(await page.evaluate(revisions)).toEqual(["confirm", "confirm", "draft"])
    await press(page, "Back to meeting")
    await until(page, `!!${button("Start implementation")} && document.querySelector('.engineering-finding[aria-pressed=true]')?.innerText.includes('Validate time zones')`, "restored reviewed scope")
    expect(await page.evaluate(`document.querySelector('.engineering-question input').value`)).toBe("Only my project")
    expect(await page.evaluate(`document.querySelectorAll('article.engineering-source').length`)).toBe(1)
    await press(page, "Start implementation")
    await until(page, `!!${button("Open work · pending")}`, "pending work")
    for (const state of ["running", "failed", "interrupted", "completed"]) {
      await page.evaluate(`engineeringFixture.state('${state}')`)
      await press(page, "Refresh")
      await until(page, `!!${button(`Open work · ${state}`)}`, `${state} work`)
      expect(await page.evaluate(`!!${button("Start implementation")}`)).toBe(false)
    }
    expect(await page.evaluate(`document.querySelector('.engineering').innerText`)).toMatch(/Shell exit 1[\s\S]*src\/api.ts/)
    for (const width of [1363, 375, 320]) {
      if (width < 768) await page.setMobileViewport(width, 812)
      const shell = width < 768 ? ".phone[data-phone-screen=recap]" : ".app--meetings"
      await until(page, `!!document.querySelector('${shell} [data-meeting-screen=recap] .engineering[aria-busy=false] .engineering-finding[aria-pressed=true]')`, `reviewed finding retained at ${width}px`)
      await settledReader(page)
      const changes = `document.querySelector('[role="region"][aria-label="Linked work changes"] pre')`
      expect(await page.evaluate(`${changes}?.textContent`)).toBe(`src/api.ts\n@@ -4 +4 @@\n-  data_date: string\n+  data_date?: string\n+  const note = "<button>Do not run</button>"\n+  // ${"timezone_".repeat(12)}`)
      expect(await page.evaluate(`(() => { const p=${changes}; return [p.children.length,getComputedStyle(p).whiteSpace,p.scrollWidth<=p.clientWidth+1,p.scrollHeight<=p.clientHeight+1,document.documentElement.scrollWidth<=innerWidth] })()`)).toEqual([0,"pre-wrap",true,true,true])
      expect(await page.evaluate(`document.querySelector('.engineering-detail').innerText`)).toContain("Verification · Shell exit 1")
      expect(await page.evaluate(`document.querySelector('.engineering-question input').value`)).toBe("Only my project")
      const captures = process.env.YCODING_MEETING_CAPTURE_DIR
      if (captures) {
        await page.evaluate(`${changes}.scrollIntoView({block:'center'})`)
        await settledReader(page)
        await Bun.write(`${captures}/changes-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
      }
    }
    expect(await page.evaluate(revisions)).toEqual(["confirm", "confirm", "draft", "implement"])
  } finally { await page.close() }
}, 40000)

for (const width of [1363, 375]) test(`Engineering reader: restore paged moment, caret and scroll through reconnect and a side trip at ${width}px`, async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "longReview", width)
    await openEngineering(page)
    await press(page, "More evidence")
    const anchor = `Array.from(document.querySelectorAll('article.engineering-source')).find(row=>row.textContent.includes('Observation 42'))`
    await until(page, `!!${anchor}`, "paged moment")
    await page.evaluate(`${anchor}.scrollIntoView({block:'center'}); ${anchor}.querySelector('button').click()`)
    await fill(page, "article textarea", "private correction")
    await page.evaluate(`const field=document.querySelector('article textarea'); field.focus(); field.setSelectionRange(3,7); field.scrollIntoView({block:'center'})`)
    await settledReader(page)
    const position = `(() => {
      const row = ${anchor}, field = row.querySelector('textarea'), box = field.getBoundingClientRect()
      const top = row.getBoundingClientRect().top, pane = row.closest('section').getBoundingClientRect()
      const outer = ${meetingScroll}.getBoundingClientRect()
      return { moment: JSON.parse(row.dataset.moment), top: Math.round(top),
        inPage: Math.round(top - outer.top), inPane: Math.round(top - pane.top),
        selection: [field.value, field.selectionStart, field.selectionEnd, document.activeElement === field],
        visible: box.top >= Math.max(outer.top, pane.top) && box.bottom <= Math.min(outer.bottom, pane.bottom) &&
          document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === field }
    })()`
    const before = await page.evaluate(position)
    expect(before).toEqual({ moment: ["line-42", "source-A", "ev_42", "4", "1"], top: expect.any(Number), inPage: expect.any(Number), inPane: expect.any(Number), selection: ["private correction", 3, 7, true], visible: true })
    const reads = `window.requestLog.filter(row => row.operation === 'meeting.review' && row.input?.meeting_id === 'meeting_fixture').map(row => row.input.cursor ?? 'initial')`
    expect(await page.evaluate(reads)).toEqual(["initial", "more"])
    await page.evaluate(`remoteDisconnect()`)
    await until(page, `${reads}.length >= 4 && !!${anchor}?.querySelector('textarea') && ${button("Refresh")}?.disabled === false`, "restored paged correction")
    await settledReader(page)
    expect(await page.evaluate(reads)).toEqual(["initial", "more", "initial", "more"])
    expect(await page.evaluate(position)).toEqual(before)
    await page.evaluate(`document.querySelector('button[aria-label="Back to meetings"]').click()`)
    await openEngineering(page)
    await until(page, `!!${anchor}?.querySelector('textarea')`, "reopened correction")
    await settledReader(page)
    expect(await page.evaluate(reads)).toEqual(["initial", "more", "initial", "more", "initial", "more"])
    expect(await page.evaluate(position)).toEqual(before)
    expect(await page.evaluate(`JSON.stringify([localStorage,sessionStorage]).includes('private correction')`)).toBe(false)
    expect(await page.evaluate(revisions)).toEqual([])
  } finally { await page.close() }
}, 30000)

for (const session of ["ses_child", "ses_archived"]) test(`Engineering authority: the phone cannot borrow a root Session for import or media from ${session}`, async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, `meetingMedia&session_id=${session}`, 375)
    await until(page, `providerAuthState().view?.id === '${session}'`, "non-authorizing Session selected")
    const selected = `providerAuthState().selectedSessionInfo`
    expect(await page.evaluate(`[${selected}.id, ${selected}.parentID ?? null, ${selected}.archived]`)).toEqual([session, session === "ses_child" ? "ses_fixture" : null, session === "ses_archived"])
    await press(page, "Import recording")
    await fill(page, ".engineering-import input", "yminutes://fixture/meeting/package")
    expect(await page.evaluate(`document.querySelector('.engineering-import .field__hint').innerText`)).toContain("Open a Session in this project")
    expect(await page.evaluate(`${button("Open package")}.disabled`)).toBe(true)
    await page.evaluate(`document.querySelector('.engineering-import form').requestSubmit()`)
    await openEngineering(page)
    await pick(page, 0)
    await until(page, `!!${button("All moments")} && !!${button("Get frame")}`, "saved text and media controls")
    expect(await page.evaluate(`document.querySelector('.engineering-pair').innerText`)).toContain("ไม่บังคับ data_date")
    expect(await page.evaluate(`[${button("Get clip")}.disabled, ${button("Get frame")}.disabled]`)).toEqual([true, true])
    await page.evaluate(`${button("Get clip")}.click(); ${button("Get frame")}.click()`)
    await settledReader(page)
    expect(await page.evaluate(`[providerAuthState().activeSessionID, !!${mediaRegion}, ${meetingMutations}]`)).toEqual([session, false, []])
  } finally { await page.close() }
}, 30000)

test("Engineering import: require a file provider, open the returned ID beyond page one, do not start capture", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "olderImport", 375)
    expect(await page.evaluate(`document.querySelector('.engineering-import .meeting-meta').innerText`)).toMatch(/^ycoding · Studio Mac$/i)
    await press(page, "Import recording")
    expect(await page.evaluate(`document.querySelector('.engineering-import').innerText`)).toContain("Start passive capture on the runtime computer in Desktop or the terminal.")
    await fill(page, ".engineering-import input", "recordings/review.mp4")
    expect(await page.evaluate(`document.querySelector('.engineering-import button[type=submit]').disabled`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.engineering-import .field__hint').innerText`)).toBe("Choose a provider for this recording.")
    expect(await page.evaluate(meetingMutations)).toEqual([])
    await fill(page, ".engineering-import select", "google")
    await press(page, "Import with YMinutes")
    await until(page, `document.querySelector('.meeting-head h1')?.innerText.includes('เขตเวลา') && document.querySelectorAll('.engineering-finding').length === 2`, "direct review")
    expect(await page.evaluate(`${meetingMutations}[0].input`)).toEqual({ action: "import", session_id: "ses_fixture", path: "recordings/review.mp4", provider: "google", request_id: expect.any(String) })
    expect(await page.evaluate(revisions)).toEqual(["import"])
  } finally { await page.close() }
}, 25000)

test("Engineering review: only stop existing passive capture, retrieve bounded artifacts and interrupt a private question", async () => {
  const page = await browser.openPage()
  try {
    await engineeringPage(page, "passive")
    await until(page, `!!document.querySelector('.meeting-recent__row:enabled')`, "active recording")
    await page.evaluate(`document.querySelector('.meeting-recent__row').click()`)
    await press(page, "Stop passive capture")
    await until(page, `document.querySelectorAll('.engineering-finding').length === 2`, "finalized package")
    expect(await page.evaluate(`${meetingMutations}[0].input.session_id`)).toBe("ses_original")
    await pick(page, 0)
    await press(page, "Get clip")
    await until(page, `document.querySelector('article.engineering-source')?.innerText.includes('yminutes://fixture/meeting/clip/0')`, "clip reference")
    await press(page, "Get frame")
    await until(page, `document.querySelector('.engineering')?.innerText.includes('No frame for this observation')`, "missing frame")
    await fill(page, ".engineering-question input", "Is it required?")
    await fill(page, ".engineering-question textarea", "src/api.ts#L1-L2")
    await press(page, "Analyze")
    await press(page, "Cancel analysis")
    await until(page, `/interrupted/i.test(document.querySelector('.engineering')?.innerText) && !!${button("Analyze")}`, "interrupted private answer")
    expect(await page.evaluate(revisions)).toEqual(["passive-stop", "clip", "frame", "analyze", "cancel"])
  } finally { await page.close() }
}, 30000)

for (const theme of ["light", "dark"] as const) for (const width of [1363, 375]) {
  test(`Private engineering review · ${theme} · ${width}`, async () => {
    const page = await browser.openPage()
    const captures = process.env.YCODING_MEETING_CAPTURE_DIR
    const click = (name: string) => page.evaluate(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === ${JSON.stringify(name)}).click()`)
    const settle = () => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`)
    const capture = async (name: string) => {
      await settle()
      if (captures) await Bun.write(`${captures}/${theme}-${width}-${name}.png`, Buffer.from(await page.screenshot(), "base64"))
      expect(await page.evaluate(`[...document.querySelectorAll('.meeting-page-host, .engineering, .engineering-form, .engineering-question, .engineering-pair, .engineering-pair > section, .engineering-source')].filter(el=>el.scrollWidth>el.clientWidth+1).map(el=>el.className)`)).toEqual([])
    }
    try {
      await page.setViewport(width, width > 768 ? 936 : 812)
      await page.setReducedMotion(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&engineering=1&theme=${theme}#screen/23`)
      await numberedMeeting(page, 23, width)
      await until(page, `document.querySelector('.meeting-recent__row')?.innerText.includes('YMinutes')`, "project recording")
      await capture("home")
      await click("Import recording")
      await page.evaluate(`(() => {const field = document.querySelector('.engineering-import input'); field.value='yminutes://fixture/meeting/package'; field.dispatchEvent(new Event('input',{bubbles:true}))})()`)
      await until(page, `document.querySelector('.engineering-import button[type="submit"]:enabled') !== null`, "enabled package import")
      await click("Open package")
      await until(page, `document.querySelectorAll('.engineering-finding').length === 2`, "private findings")
      expect(await page.evaluate(`${meetingMutations}[0].input`)).toEqual({ action: "import", session_id: "ses_fixture", package: "yminutes://fixture/meeting/package", request_id: expect.any(String) })
      await page.evaluate(`document.querySelector('.engineering').scrollIntoView({block:'start'}); document.querySelector('.engineering-finding').click()`)
      await until(page, `document.querySelectorAll('.engineering-source article, article.engineering-source').length === 3`, "only cited evidence")
      expect(await page.evaluate(`document.querySelector('.engineering-pair').innerText`)).toContain("ไม่บังคับ data_date")
      expect(await page.evaluate(`document.querySelector('.engineering-pair').innerText`)).toContain("contracts/api.json:4–4")
      await capture("finding")
      await page.evaluate(`document.documentElement.style.fontSize='20px'`)
      await capture("large")
      expect(await page.evaluate(`${meetingMutations}.map(x=>x.input.action)`)).toEqual(["import"])
      if (width > 768) {
        expect(await page.evaluate(`(() => { const grip = document.querySelector('.engineering-grip'); grip.focus(); grip.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true})); return [grip.getAttribute('aria-valuenow'),document.activeElement===grip] })()`)).toEqual(["42", true])
      }
      await page.evaluate(`document.querySelector('article.engineering-source button').click(); const input=document.querySelector('article.engineering-source textarea'); input.value='ถอนข้อเสนอ'; input.dispatchEvent(new Event('input',{bubbles:true}))`)
      await click("Save correction")
      await until(page, `document.querySelector('.engineering-pair')?.innerText.includes('Corrected source') && !document.querySelector('article textarea')`, "source correction marked stale")
      await page.evaluate(`document.querySelectorAll('.engineering-finding')[1].click()`)
      await until(page, `document.querySelectorAll('article.engineering-source').length === 1`, "task evidence")
      await click("Confirm")
      await until(page, `document.querySelector('.engineering-pair')?.innerText.includes('Draft task')`, "confirmed scope")
      await click("Draft task")
      await until(page, `document.querySelector('.engineering-pair')?.innerText.includes('Open work')`, "linked draft")
      await capture("draft")
      expect(await page.evaluate(`${meetingMutations}.map(x=>x.input.action)`)).toEqual(["import", "correct", "confirm", "draft"])
      await click("Delete meeting")
      await click("Keep")
      expect(await page.evaluate(`${meetingMutations}.length`)).toBe(4)
      await click("Delete meeting")
      await click("Delete permanently")
      await until(page, `document.querySelector('.meeting-home') !== null && document.querySelector('.meeting-recent__row') === null`, "empty project")
      expect(await page.evaluate(`${meetingMutations}.map(x=>x.input.action)`)).toEqual(["import", "correct", "confirm", "draft", "delete"])
    } finally {
      await page.close()
    }
  }, 45000)
}
