import { afterAll, beforeAll, expect, test } from "bun:test"
import { caseLimit, decodeArray, decodeRecord, decodeString, until, type Page } from "./cdp"
import {
  current,
  element,
  idle,
  input,
  named,
  openResult,
  openSearch,
  point,
  ready,
  tab,
  tap,
  typeText,
} from "./phone-connected-actions"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

let run: PhoneRuntime
let sessionID: string
const title = "Phone detail owner · ทดสอบ"
const dialog = "dialog[open]"
const body = ".phone__page"
const settledRoute = `Boolean(document.querySelector('.phone[data-phone-screen] ${body}[aria-busy="false"]'))`
const microphonePermission = `navigator.permissions.query({name:'microphone'}).then(result => result.state)`
const available = (label: string) =>
  `Boolean(${named(label, body)} && !${named(label, body)}.matches(':disabled,[aria-disabled=true]'))`

beforeAll(async () => {
  run = await startPhoneRuntime()
  await run.prepareMeetingCapture()
  sessionID = await run.create(title)
  await run.create("Unrelated Session")
  const page = await run.open()
  try {
    await ready(page, run.url())
    await run.verifyTelemetryOff(page)
  } finally {
    await page.close()
  }
}, 360_000)

afterAll(async () => {
  await run?.close()
}, 180_000)

async function records() {
  const sessions = decodeArray(decodeRecord)(decodeRecord(await run.api("session.list")).data)
  return run.scopeReceipt({
    sessions: sessions
      .map((item) => {
        const time = decodeRecord(item.time)
        return [item.id, item.parentID, item.title, time.archived, time.pinned, time.removed]
      })
      .toSorted((a, b) => decodeString(a[0]).localeCompare(decodeString(b[0]))),
    watermark: decodeRecord(await run.api("session.snapshot", sessionID)).watermark,
    autonomy: await run.api("session.autonomy.get", sessionID),
    device: decodeRecord(await run.api("remote.get")).device,
  })
}

async function visit(screen: number, check: (page: Page) => Promise<void>) {
  const original = await records()
  const page = await run.open()
  try {
    await page.navigate(`${run.url(sessionID)}#screen/${screen}`)
    await until(page, `Boolean(document.querySelector('.phone__page, .app .top-bar__switcher, .app .audio-bar'))`)
    await until(page, settledRoute)
    await idle(page)
    await check(page)
    await run.assertUnchanged(original, await records())
  } finally {
    await page.close()
  }
}

async function activate(page: Page, name: string, parent = body) {
  await tap(page, named(name, parent))
  await idle(page)
}

test(
  "phone details: Pair and Machine manager share one-use enrollments without retaining or replaying a code",
  async () => {
    await visit(67, async (page) => {
      const pending = `(async () => {
        const response = await fetch('/api/devices/enrollments', {cache: 'no-store', redirect: 'error'})
        if (!response.ok) throw Error('Local enrollment read returned ' + response.status)
        const entries = (await response.json()).enrollments
        if (entries.some(entry => 'code' in entry || 'codeHash' in entry)) throw Error('Pending list exposed private data')
        return entries.map(entry => entry.enrollmentID)
      })()`
      const code = `document.querySelector('[data-enrollment-expires] input[readonly]')`
      const controls = `document.querySelector('[data-enrollment-controls]')`
      const countdown = `${controls}?.querySelector('[role=timer]')?.textContent`
      const privateReceipt = `(() => {
        const receipt = ${code}
        const command = document.querySelector('[data-enrollment-expires] pre')?.textContent
        const exposure = location.href + JSON.stringify(history.state) + JSON.stringify(localStorage) + JSON.stringify(sessionStorage)
        return [!!receipt && /^[A-Z0-9]{4}(-[A-Z0-9]{4}){4}$/.test(receipt.value),
          command?.startsWith('ycoding remote enroll enr_'), command?.includes(' --relay ' + location.origin),
          !!receipt && !command?.includes(receipt.value) && !exposure.includes(receipt.value),
          Number(document.querySelector('[data-enrollment-expires]')?.dataset.enrollmentExpires) > Date.now()]
      })()`
      const create = "Create enrollment code"
      await current(page, "pair")
      await until(page, available(create))
      expect(await page.evaluate(pending)).toEqual([])
      expect(await page.evaluate(`!!${code} || !!${controls}`)).toBe(false)
      await input(page, '.phone__page input[placeholder="Use the computer name"]', "Bench")
      await activate(page, create)
      await until(page, `!!${code} && !!${controls}`)
      expect(await page.evaluate(privateReceipt)).toEqual([true, true, true, true, true])
      expect(await page.evaluate(`document.querySelector('[data-enrollment-expires] pre').textContent.endsWith(" --name='Bench'")`)).toBe(true)
      expect(await page.evaluate(countdown)).toMatch(/^(10:00|9:\d\d)$/)
      const first = await page.evaluate(pending, decodeArray(decodeString))
      expect(first).toHaveLength(1)
      expect(await page.evaluate(`${controls}.querySelector('[data-enrollment-id]').dataset.enrollmentId`)).toBe(first[0])
      await activate(page, "Replace enrollment code")
      await until(page, `document.activeElement === ${named("Cancel", ".pd-confirm")}`)
      await activate(page, "Cancel", ".pd-confirm")
      expect(await page.evaluate(pending)).toEqual(first)
      expect(await page.evaluate(privateReceipt)).toEqual([true, true, true, true, true])
      await activate(page, "Replace enrollment code")
      await activate(page, "Replace", ".pd-confirm")
      await until(page, `!!${code} && ${controls}?.querySelector('[data-enrollment-id]')?.dataset.enrollmentId !== ${JSON.stringify(first[0])}`)
      const next = await page.evaluate(pending, decodeArray(decodeString))
      expect(next).toHaveLength(1)
      expect(next).not.toEqual(first)
      expect(await page.evaluate(privateReceipt)).toEqual([true, true, true, true, true])
      await activate(page, "Hide code")
      expect(await page.evaluate(`[!!${code}, !!${controls}, document.body.innerText.includes('A pending code cannot be shown again.')]`)).toEqual([false, true, true])
      await ready(page, `${run.url(sessionID)}#screen/109`)
      await current(page, "machines")
      await until(page, `!!${controls}`)
      expect(await page.evaluate(`[!!${code}, ${controls}.querySelector('[data-enrollment-id]').dataset.enrollmentId, !!${named("Replace enrollment code", body)}]`)).toEqual([false, next[0], true])
      expect(await page.evaluate(pending)).toEqual(next)
      await activate(page, "Revoke code")
      await until(page, `document.activeElement === ${named("Cancel", ".pd-confirm")}`)
      await activate(page, "Revoke", ".pd-confirm")
      await until(page, `${available(create)} && !${controls} && document.body.innerText.includes('Enrollment code revoked. It no longer works.')`)
      expect(await page.evaluate(pending)).toEqual([])
      expect(await page.evaluate(`document.activeElement === ${named(create, body)}`)).toBe(true)
    })
  },
  caseLimit,
)

test(
  "phone details: Meet exposes four source choices, mic starts off and an invalid link cannot start a room",
  async () => {
    const history = await run.meetingHistory()
    await visit(23, async (page) => {
      await current(page, "meet")
      const permission = await page.evaluate(microphonePermission, decodeString)
      expect(permission).not.toBe("granted")
      expect(await page.evaluate(`(() => {
        const home = document.querySelector('.phone__page [aria-label="Meeting home"]')
        if (!home) return null
        return {
          route: location.hash,
          session: new URLSearchParams(location.search).get('session_id'),
          device: new URLSearchParams(location.search).get('device_id'),
          sources: Array.from(home.querySelectorAll('[aria-label="Meeting capture sources"] button'), b => b.innerText.trim()),
          mic: home.querySelector('[aria-label="Meeting capture sources"] button[aria-pressed]')?.getAttribute('aria-pressed'),
          start: home.querySelector('.meeting-record-cta')?.innerText.trim(),
        }
      })()`)).toEqual({
        route: "#screen/23",
        session: sessionID,
        device: run.deviceID,
        sources: ["Meet tab", "Mic off", "Add Meet link"],
        mic: "false",
        start: "Start recording",
      })
      await ready(page, run.url())
      await tab(page, "Meet", "meet")
      expect(await page.evaluate(available("Choose audio source"))).toBe(true)
      const button = await point(page, named("Choose audio source", body))
      expect([button.x, button.y, button.width, button.height]).toEqual([195, 317, 318, 50])
      await activate(page, "Choose audio source")
      const names = ["Meeting tab", "System audio", "Microphone", "Paste meeting link"]
      const rows = await page.evaluate(
        `Array.from(document.querySelectorAll('dialog[open] button, dialog[open] [role=switch]')).filter(node => !node.getAttribute('aria-label')?.startsWith('Close ')).map(node => [node.getAttribute('aria-label') ?? node.innerText.trim(),node.getBoundingClientRect().height])`,
      )
      expect(rows).toEqual(names.map((name) => [name, 58]))
      expect(await page.evaluate(`Array.from(document.querySelectorAll("dialog[open] .pd-source"), button => {
        const label = Array.from(button.childNodes).find(node => node.nodeType === Node.TEXT_NODE && node.textContent.trim().length > 0)
        if (!label) return null
        const range = document.createRange()
        range.selectNodeContents(label)
        return [label.textContent.trim(), range.getBoundingClientRect().left]
      })`)).toEqual([["Meeting tab", 23], ["System audio", 23], ["Paste meeting link", 23]])
      const mic = named("Microphone", dialog)
      expect(await page.evaluate(`${mic}.getAttribute('aria-checked')`)).toBe("false")
      await activate(page, "Close Audio source", dialog)
      expect(
        await page.evaluate(
          `!document.querySelector('dialog[open]') && document.activeElement === ${named("Choose audio source", body)}`,
        ),
      ).toBe(true)
      await activate(page, "Choose audio source")
      await activate(page, "Paste meeting link", dialog)
      await current(page, "link")
      await input(page, 'input[aria-label="Meeting link"]', "https://invalid.example/abc-defg-hij")
      expect(
        await page.evaluate(`Boolean(${named("Join preview", body)}?.matches(':disabled,[aria-disabled=true]'))`),
      ).toBe(true)
      expect(await page.evaluate(`location.href.includes('invalid.example')`)).toBe(false)
      await page.evaluate(`${element('input[aria-label="Meeting link"]')}.select()`)
      await typeText(page, "abc-defg-hij")
      await activate(page, "Join preview")
      await current(page, "live")
      const grant = element('input[aria-label="Everyone agrees to process mixed room audio"]')
      expect(await page.evaluate(`[Boolean(${grant}), ${named("Join meeting", body)}?.disabled, Boolean(${named("Start recording", body)}), location.href.includes('abc-defg-hij')]`)).toEqual([false, false, false, false])
      await activate(page, "Cancel")
      await current(page, "link")
      expect(await page.evaluate(`${element('input[aria-label="Meeting link"]')}.value`)).toBe("abc-defg-hij")
      expect(await page.evaluate(microphonePermission)).toBe(permission)
      expect(await page.evaluate(`document.querySelectorAll('audio, video, [autoplay]').length`)).toBe(0)
      expect(await run.meetingHistory()).toEqual(history)
    })
  },
  caseLimit,
)

test(
  "phone details: Voice & audio has a labelled input choice without opening the microphone",
  async () => {
    await visit(56, async (page) => {
      const control = element('select[aria-label="Input device"]')
      const observed = await page.evaluate(`(() => {
      const input = ${control}
      return input ? [input.value,input.selectedOptions[0]?.textContent,input.getBoundingClientRect().height >= 44] : null
    })()`)
      expect(observed).toEqual(["", "System default", true])
      await current(page, "setvoice")
      await until(page, `${element('select[aria-label="Voice account"]')}?.disabled && document.body.innerText.includes('Voice is off.')`)
      const service = element('select[aria-label="Voice service"]')
      expect(await page.evaluate(`(() => {
        const field = ${service}
        return [field.disabled, field.value, Array.from(field.options, option => [option.label, option.disabled, option.selected])]
      })()`)).toEqual([false, "geminiLive", [
        ["On this device", false, false],
        ["Gemini Live unavailable", true, true],
      ]])
      expect(await page.evaluate(`${named("Play sample", body)}.disabled`)).toBe(true)
      await tap(page, service)
      await until(page, `${service}.matches(':open')`)
      await page.pressEscape()
      await until(page, `!${service}.matches(':open')`)
      expect(await page.evaluate(`[document.activeElement === ${service}, ${service}.value]`)).toEqual([true, "geminiLive"])
      expect(await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.voice.'))`)).toEqual([])
      expect(await page.evaluate(microphonePermission)).not.toBe("granted")
      expect(
        await page.evaluate(`speechSynthesis.speaking || Boolean(document.querySelector('audio, video, [autoplay]'))`),
      ).toBe(false)
      await activate(page, "Voice preview")
      await current(page, "voice")
      expect(await page.evaluate(`Boolean(${named("Start voice", body)}) && !${named("End voice", body)}`)).toBe(true)
      expect(await page.evaluate(microphonePermission)).not.toBe("granted")
    })
  },
  caseLimit,
)

test(
  "phone details: a targetless decision, restore, private Ask or stop cannot act on the open chat",
  async () => {
    await visit(88, async (page) => {
      expect(
        await page.evaluate(
          `document.querySelector('.phone__header')?.innerText.includes('Pending decisions') ?? false`,
        ),
      ).toBe(true)
      await current(page, "reviews")
      await tab(page, "Explore", "explore")
      for (const [id, heading, forbidden] of [
        ["approve", "Allow this edit?", ["Allow once", "Allow this session", "Deny"]],
        ["guard", "Guardrail review", ["Keep blocked", "Approve once"]],
        ["restore", "Restore three files?", ["Restore files"]],
        ["stop", "Stop this task?", ["Stop task"]],
        ["ask", "Ask about meeting", ["Ask privately"]],
        ["end", "End meeting?", ["End and review"]],
      ] as const) {
        await openSearch(page)
        await openResult(page, id, heading)
        expect(await page.evaluate(`Boolean(document.querySelector('.phone__page')?.innerText.trim())`)).toBe(true)
        for (const label of forbidden) expect(await page.evaluate(available(label)), `${id}: ${label}`).toBe(false)
        await activate(page, "Back", ".phone__header")
        await current(page, "search")
        await activate(page, "Back", ".phone__header")
        await current(page, "explore")
      }
    })
  },
  caseLimit,
)

test(
  "phone details: Settings changes the browser theme, survives reopening and follows the system again",
  async () => {
    await visit(49, async (page) => {
      expect(await page.evaluate(available("Theme"))).toBe(true)
      await current(page, "setappearance")
      await activate(page, "Theme")
      await current(page, "themes")
      await activate(page, "Paper")
      const theme = `[document.documentElement.dataset.themePreference,document.documentElement.dataset.theme]`
      expect(await page.evaluate(theme)).toEqual(["light", "light"])
      await page.navigate("about:blank")
      await ready(page, `${run.url(sessionID)}#screen/49`)
      await until(page, settledRoute)
      await current(page, "setappearance")
      expect(await page.evaluate(theme)).toEqual(["light", "light"])
      await activate(page, "Theme")
      await activate(page, "System")
      expect(await page.evaluate(theme)).toEqual(["system", "dark"])
    })
  },
  caseLimit,
)

test(
  "phone details: reference actions use the 93px rhythm and stay local even for Delete permanently",
  async () => {
    await visit(130, async (page) => {
      const actions = ["Apply changes", "Cancel", "Delete permanently"]
      const buttons = await page.evaluate(`(() => {
      const controls = [${actions.map((name) => named(name, body)).join(",")}]
      return controls.map(node => {
        if (!node) return null
        const box = node.getBoundingClientRect()
        return [box.x,box.y,box.width,box.height,getComputedStyle(node).borderRadius]
      })
    })()`)
      expect(buttons).toEqual([
        [20, 101, 350, 48, "14px"],
        [20, 194, 350, 48, "14px"],
        [20, 287, 350, 48, "14px"],
      ])
      await current(page, "buttons")
      await activate(page, "Delete permanently")
      await current(page, "buttons")
      expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(0)
      expect(await run.absent(sessionID)).toBe(false)
    })
  },
  caseLimit,
)
