import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { current, editor, element, idle, named, ready, screen, tap } from "./phone-connected-actions"
import { events, startEvidence, tracePhone, type Evidence } from "./phone-connected-evidence"
import { blankTargets, observePhone, measurePhone, type PhoneObserver } from "./phone-connected-observer"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

let run: PhoneRuntime
let evidence: Evidence
let sessionID: string
let history: Promise<string[]> | undefined
const count = 320
const title = "Local transcript continuity"
const historyRows = decodeArray(decodeRecord)
const messageID = () => `msg_${crypto.randomUUID().replaceAll("-", "")}`
const scenarios = ["navigation", "resize", "reconnect", "streaming"] as const
type Scenario = (typeof scenarios)[number]

beforeAll(async () => {
  run = await startPhoneRuntime()
  evidence = await startEvidence(run)
  sessionID = await run.create(title)
}, 360_000)

afterAll(async () => {
  await run?.close()
}, 180_000)

async function transcript() {
  const rows = historyRows(decodeRecord(await run.api("message.list", sessionID)).data)
  return rows.map((item) => ({
    id: decodeString(item.id),
    shellID: decodeString(item.shellID),
    exit: item.exit,
    status: item.status,
    output: decodeString(decodeRecord(item.output).output),
  }))
}

async function loadHistory() {
  const ids: string[] = []
  for (let i = 0; i < count; i++) {
    const id = messageID()
    await run.api("session.shell", sessionID, { id, command: `printf 'record-%s' ${i}` })
    ids.push(id)
  }
  const saved = await transcript()
  const newest = decodeRecord(await run.api("session.snapshot", sessionID))
  const window = historyRows(newest.messages).map((row) => decodeString(row.id))
  await evidence.record("long-transcript", { sessionID, ids, saved, window, older: Boolean(newest.before) })
  expect(saved.map((row) => row.id)).toEqual(ids)
  expect(new Set(saved.map((row) => row.shellID)).size).toBe(count)
  expect(saved.filter((row, i) => row.exit !== 0 || row.status !== "exited" || row.output !== `record-${i}`)).toEqual(
    [],
  )
  expect(window).toEqual(ids.slice(-100))
  expect(decodeString(newest.before).length).toBeGreaterThan(0)
  return ids
}

async function checkFocus(page: Page, observer: PhoneObserver) {
  await current(page, "focus")
  await settled(
    () => Promise.resolve(observer.selected(sessionID)),
    () => `Expected one selected live track and one index, saw ${JSON.stringify(observer.active())}`,
  )
  expect(
    await page.evaluate(
      `({id:new URLSearchParams(location.search).get('session_id'),composer:document.querySelectorAll('${editor}').length,desktop:document.querySelectorAll('.workspace__scroll,.top-bar__switcher').length})`,
    ),
  ).toEqual({ id: sessionID, composer: 1, desktop: 0 })
}

async function cycle(page: Page, observer: PhoneObserver, scenario: Scenario, ids: string[]) {
  const initial = await page.evaluate(`performance.timeOrigin`, decodeNumber)
  if (scenario === "navigation") {
    await tap(page, named("Back"))
    await current(page, "sessions")
    const row = element(`[data-session-id="${sessionID}"]`)
    await until(page, `Boolean(${row})`)
    await tap(
      page,
      `(${row}.matches('button') ? ${row} : ${row}.querySelector('button:not([aria-haspopup]):not([aria-label^="Manage "])'))`,
    )
  }
  if (scenario === "resize") {
    for (const [width, height] of [
      [320, 568],
      [844, 390],
      [390, 487],
      [390, 844],
    ] as const) {
      await page.setMobileViewport(width, height)
      await idle(page)
      expect(
        await page.evaluate(`[innerWidth,innerHeight,visualViewport.width,visualViewport.height,${screen}]`),
      ).toEqual([width, height, width, height, "focus"])
    }
  }
  if (scenario === "reconnect") {
    const prior = observer.generation()
    await page.setOffline(true)
    try {
      await until(page, "!navigator.onLine")
      await settled(
        () => Promise.resolve(observer.active().length === 0),
        () => "Offline left a live subscription",
      )
    } finally {
      await page.setOffline(false)
    }
    await until(page, "navigator.onLine")
    await settled(
      () => Promise.resolve(observer.generation() > prior),
      () => "No new relay connection after network recovery",
    )
  }
  if (scenario === "streaming") {
    const id = messageID()
    const receipt = decodeRecord(
      await run.api("session.prompt", sessionID, { id, text: `Observe ${id}`, delivery: "queue", resume: false }),
    )
    expect(receipt).toMatchObject({ id, sessionID, delivery: "queue", type: "user" })
    ids.push(id)
    await until(page, `Boolean(document.querySelector('.phone [data-message-id="${id}"]'))`)
    await settled(
      () => Promise.resolve(observer.delivered(id)),
      () => `Missing live event for admitted input ${id}`,
    )
  }
  await checkFocus(page, observer)
  expect(await page.evaluate("performance.timeOrigin")).toBe(initial)
}

for (const scenario of scenarios) {
  test(`Connected phone resources: ${scenario} preserves the reader, history and one live subscription`, async () => {
    const initialTargets = await blankTargets(run.debugPort)
    const page = await run.open()
    const admitted: string[] = []
    const trace: Record<string, unknown> = { scenario, sessionID, admitted, build: run.build }
    try {
      await tracePhone(page)
      await page.setSafeAreaInsets(9, 12)
      await ready(page, run.url(sessionID))
      await current(page, "focus")
      await page.navigate("about:blank")
      const saved = await (history ??= loadHistory())
      trace.historyMessages = saved.length
      const observer = await observePhone(page, run, initialTargets)
      try {
        await ready(page, run.url(sessionID))
        await checkFocus(page, observer)
        await until(page, `Boolean(document.querySelector('.phone [data-message-id="${saved.at(-1)}"]'))`)
        const before = await run.api("session.pending.list", sessionID)
        trace.before = before
        const draft = await page.evaluate(`${element(editor)}.value`, decodeString)
        expect(draft).toBe("")
        const samples = await measurePhone(
          page,
          observer,
          scenario,
          sessionID,
          saved,
          () => cycle(page, observer, scenario, admitted),
          trace,
        )
        trace.samples = samples
        trace.after = await run.api("session.pending.list", sessionID)
        trace.stored = (await transcript()).map((row) => row.id)
        trace.finalDraft = await page.evaluate(`${element(editor)}.value`, decodeString)
        trace.initialDraft = draft
        expect(trace.finalDraft).toBe(draft)
        expect(trace.stored).toEqual(saved)
        const pending = (value: unknown) => historyRows(value).map((row) => row.id)
        expect(pending(trace.after)).toEqual([...pending(before), ...admitted])
        expect(observer.duplicates()).toEqual([])
        expect(admitted.every((id) => observer.delivered(id))).toBe(true)
        expect(samples.filter((item) => item.phase === "after" && item.mode === "idle").length).toBeGreaterThanOrEqual(
          3,
        )
        expect(
          samples.filter((item) => item.phase === "after" && item.mode === "active").length,
        ).toBeGreaterThanOrEqual(3)
        trace.outcome = "passed"
      } finally {
        trace.network = observer.trace
        trace.duplicates = observer.duplicates()
        await observer.close()
      }
    } finally {
      trace.events = await events(page).catch(() => null)
      await evidence.record(`resource-${scenario}`, trace).finally(() => page.close())
    }
  }, 1_800_000)
}
