import { strict } from "node:assert"
import { decodeArray, decodeNumber, decodeRecord, decodeString, type Page, settled, until } from "./cdp"
import { supersededPages } from "./connected-inventory"
import {
  current,
  editor,
  element,
  input,
  named,
  openResult,
  openSearch,
  ready,
  searchBox,
  tab,
  tap,
} from "./phone-connected-actions"
import {
  captureDestination,
  checkDestination,
  checkLayout,
  events,
  inspectPhone,
  tracePhone,
  waitForDestination,
  type Destination,
  type Evidence,
  type PhoneAudit,
} from "./phone-connected-evidence"
import { blankTargets, checkReads, observePhone, type PhoneObserver } from "./phone-connected-observer"
import type { PhoneRuntime } from "./phone-connected-runtime"

const headings = new Map([
  ["home", "YCoding"],
  ["sessions", "Chats"],
  ["team", "Runs"],
  ["meet", "Meetings"],
  ["explore", "Explore"],
])
const scroller = element(".phone__scroll")

async function shortFocus(page: Page, width: number, height: number) {
  await page.setMobileViewport(width, height)
  await page.setSafeAreaInsets(0, 0)
  await until(page, `innerWidth === ${width} && innerHeight === ${height} && Boolean(${element(editor)})`)
  await waitForDestination(page, "focus")
  const frame = await inspectPhone(page)
  const editing = await page.evaluate(`document.activeElement === ${element(editor)} && ${element(editor)}.value === 'x'`)
  return { width, height, frame, editing }
}

function checkComposerTargets(frame: Record<string, unknown>) {
  const controls = decodeArray(decodeRecord)(frame.controls)
  for (const name of ["Agree", "Not now"]) strict.equal(controls.some(control => control.name === name), false)
  for (const name of ["Message YCoding"]) {
    const matches = controls.filter((control) => control.name === name)
    strict.equal(matches.length, 1, name)
    const control = matches[0]!
    strict.deepEqual(control.visibleBox, [control.x, control.y, control.width, control.height], `${name} clipped`)
    strict(decodeNumber(control.width) >= 44 && decodeNumber(control.height) >= 44, `${name} too small`)
    strict.equal(control.hit, true, `${name} covered`)
    strict.equal(control.disabled, false, `${name} disabled`)
  }
  strict(decodeNumber(decodeRecord(frame.scroller).height) >= 44, "No room to scroll the transcript")
}

async function enter(page: Page, destination: Destination, run: PhoneRuntime, id: string) {
  await ready(page, destination.id === "focus" ? run.url(id) : run.url())
  await page.setSafeAreaInsets(9, 12)
  if (destination.id === "focus") {
    await until(page, `document.body.innerText.includes('Connected transcript')`)
    await current(page, "focus")
    return
  }
  await current(page, "home")
  if (destination.id === "home" || destination.id === "sessions") {
    if (destination.id === "sessions") await tab(page, "Chats", "sessions")
    await until(page, `Boolean(${element(`.phone__page [data-session-id="${id}"] button:enabled`)})`)
    return
  }
  if (destination.id === "team") return tab(page, "Runs", "team")
  if (destination.id === "meet") return tab(page, "Meet", "meet")
  await tab(page, "Explore", "explore")
  if (destination.id === "explore") return
  await openSearch(page)
  if (destination.id === "search") return
  await input(page, searchBox, destination.title)
  await openResult(page, destination.id, destination.title)
}

async function ends(page: Page, width: number, height: number, frame: Record<string, unknown>) {
  if (!frame.scroll) return null
  const scroll = decodeRecord(frame.scroll)
  const extent = decodeNumber(scroll.extent)
  if (!extent) return null
  const bottom = decodeNumber(scroll.top) < extent / 2
  await page.wheel(width / 2, height / 2, 0, (bottom ? 1 : -1) * (extent + height))
  await until(
    page,
    `(() => {
    const n = ${scroller}
    return n && Math.abs(n.scrollTop - ${bottom ? "(n.scrollHeight-n.clientHeight)" : "0"}) <= 1
  })()`,
  )
  await waitForDestination(page, String(frame.screen))
  return inspectPhone(page)
}

export async function scopeState(run: PhoneRuntime, id: string, snapshot?: Record<string, unknown>) {
  const sessions = decodeArray(decodeRecord)(decodeRecord(await run.api("session.list")).data)
  const history = snapshot ?? decodeRecord(await run.api("session.snapshot", id))
  return {
    sessions: sessions.map((item) => [
      item.id,
      item.title,
      item.parentID,
      decodeRecord(item.time).pinned,
      decodeRecord(item.time).archived,
      decodeRecord(item.time).removed,
    ]),
    watermark: history.watermark,
    device: decodeRecord(await run.api("remote.get")).device,
    autonomy: await run.api("session.autonomy.get", id),
  }
}

async function matrixScope(run: PhoneRuntime, id: string) {
  const history = decodeRecord(await run.api("session.snapshot", id))
  const session = decodeRecord(history.session)
  const current = await scopeState(run, id, history)
  const scope = {
    ...current,
    directory: decodeRecord(session.location).directory,
    epoch: decodeString(history.sourceEpoch),
    messages: decodeArray(decodeRecord)(history.messages).map(message => message.id),
    pending: decodeArray(decodeRecord)(await run.api("session.pending.list", id)).map(message => message.id),
    interaction: decodeRecord(await run.api("session.interaction.status", id)).state,
    meetings: await run.meetingHistory(),
    telemetry: await run.api("telemetry.consent.get"),
  }
  strict.equal(scope.directory, run.cwd)
  strict.equal(session.id, id)
  strict.equal(scope.sessions.length, 2)
  strict.equal(scope.sessions.filter(row => row[0] === id).length, 1)
  strict.equal(decodeRecord(scope.device).deviceID, run.deviceID)
  strict.equal(decodeRecord(scope.device).relayOrigin, run.origin)
  strict.equal(decodeRecord(scope.watermark).aggregateID, id)
  strict.deepEqual(scope.telemetry, { noticeVersion: 1 })
  strict.deepEqual(scope.pending, [])
  strict.deepEqual(scope.messages, [])
  strict(["stopped", "unavailable"].includes(decodeString(scope.interaction)))
  if (scope.meetings.exit === 0) strict.deepEqual(scope.meetings.meetings, [])
  return scope
}

export async function settledReads(
  observer: Pick<PhoneObserver, "trace" | "flush" | "active" | "duplicates" | "generation">,
  id: string,
  target: Parameters<typeof checkReads>[1],
  before?: { count: number; superseded: ReturnType<typeof supersededPages> },
) {
  const trace = observer.trace
  const key = (row: Record<string, unknown>) => `${decodeNumber(row.generation)}:${decodeString(row.request)}`
  const lost = new Set(["close", "socketError", "carrierClose", "unsubscribe", "publishDone", "subscribeError", "trackFailed"])
  const pending = new Map<string, number>()
  const canceled = new Set<string>()
  let cursor = 0
  let needsPage = false
  await settled(async () => {
    await observer.flush()
    for (; cursor < trace.length; cursor++) {
      const row = trace[cursor]!
      strict(!lost.has(decodeString(row.event)), "Unexpected disconnect or lost subscription")
      strict(row.event !== "lateResult", "Late reply after cancellation")
      if (row.event === "http") continue
      strict.equal(row.generation, observer.generation(), "Phone connection changed")
      if (row.event === "request") {
        const request = key(row)
        strict(!canceled.has(request) && !pending.has(request), "Repeated or canceled request")
        pending.set(request, cursor)
        if (row.operation === "session.list" && row.workspaceID !== undefined) {
          strict.equal(row.workspaceID, target.workspaceID, "Wrong phone workspace")
          needsPage = false
        }
      }
      if (row.event === "result") {
        const request = key(row)
        strict(!canceled.has(request), "Late reply after cancellation")
        strict(pending.delete(request), "Unmatched read result")
      }
      if (row.event !== "cancel") continue
      strict(!before || cursor < before.count, "Canceled read after phone frame")
      strict(row.operation === "session.list" && row.matched === true && row.target === "request" && row.outgoing === true,
        "Unexpected phone cancellation")
      const request = key(row)
      const index = pending.get(request)
      strict(index !== undefined && trace[index]!.operation === row.operation && trace[index]!.workspaceID === target.workspaceID,
        "Cancellation did not match a pending workspace page")
      strict.equal(trace.slice(index + 1, cursor).filter(item => item.event === "inventoryInvalidated").length, 1,
        "Missing or ambiguous inventory invalidation")
      pending.delete(request)
      canceled.add(request)
      needsPage = true
    }
    return !needsPage && !pending.size && observer.active().includes("index")
  }, () => needsPage ? "Missing replacement workspace page" :
    `Session index or reads unsettled: ${Array.from(pending.values(), index => trace[index]!.operation).join(", ")}`)
  strict.deepEqual(observer.duplicates(), [])
  const active = observer.active()
  strict.equal(trace.find(row => row.event === "open")?.generation, observer.generation(), "Not the active phone connection")
  const superseded = supersededPages(trace, target.workspaceID)
  if (before) strict.deepEqual(superseded, before.superseded, "Inventory replacement changed after measurement")
  const retired = new Set(superseded.map(page => `${page.generation}:${page.request}`))
  strict.deepEqual(retired, canceled, "Unverified phone cancellation")
  const current = trace.filter(row => (row.event !== "request" && row.event !== "cancel") || !retired.has(key(row)))
  const reads = checkReads(id, target, current, active)
  return { count: trace.length, active, atMs: performance.now(), superseded, ...reads }
}

async function checkPassiveEntry(page: Page, history: unknown) {
  const media = await page.evaluate(`(async () => ({
    microphone:(await navigator.permissions.query({ name:'microphone' })).state,
    speaking:speechSynthesis.speaking,
    playing:[...document.querySelectorAll('audio,video')].filter(node => !node.paused || node.srcObject).length,
    recovery:!!document.querySelector('.phone__page button[aria-label="Retry history"]') ||
      [...document.querySelectorAll('.phone__page button')].some(node => node.innerText.trim() === 'Retry history'),
    consent:!!document.querySelector('.telemetry-consent'),
  }))()`, decodeRecord)
  strict(["prompt", "denied"].includes(decodeString(media.microphone)))
  strict.equal(media.speaking, false)
  strict.equal(media.playing, 0)
  strict.equal(media.consent, false)
  if (history !== undefined) strict.equal(media.recovery, history === "error", "History result and retry control disagree")
  return media
}

export async function exerciseLayouts(
  run: PhoneRuntime,
  evidence: Evidence,
  audit: PhoneAudit,
  id: string,
  width: number,
  height: number,
) {
  const prefix = `${width}x${height}`
  const failures: { id: string; reason: string }[] = []
  const rows: { id: string; status: string; record?: string }[] = []
  const before = await matrixScope(run, id)
  const initial = await run.scopeReceipt(before)
  const roster: Destination[] = [
    ...evidence.destinations,
    ...["explore", "search"].map((extra) => ({
      id: extra,
      number: 0,
      page: 0,
      title: extra === "explore" ? "Explore" : "Search screens",
      group: "Navigation",
      specimens: [],
      sourceCommands: [],
    })),
  ]
  const calibrate = async (page: Page) => {
    await tracePhone(page)
    await page.setSafeAreaInsets(9, 12)
    await page.setReducedMotion(true)
    await ready(page, run.url())
    await current(page, "home").catch(async (error: unknown) => {
      await evidence.record(prefix + "-unreachable", {
        observed: await inspectPhone(page),
        events: await events(page),
        image: await evidence.capture(page, prefix + "-unreachable"),
        blocked: roster.map((item) => item.id),
        cause: "The connected landing page is missing the Home root",
      })
      throw error
    })
    await ready(page, run.url(id))
    await until(page, `document.body.innerText.includes('Connected transcript') && !document.querySelector(".telemetry-consent")`)
    await waitForDestination(page, "focus")
    const undecided = await inspectPhone(page)
    const short: Awaited<ReturnType<typeof shortFocus>>[] = []
    if (width === 390) {
      await input(page, editor, "x")
      short.push(await shortFocus(page, 390, 487), await shortFocus(page, 844, 390))
      await page.setMobileViewport(width, height)
      await page.setSafeAreaInsets(9, 12)
      await current(page, "focus")
      await page.pressKey("Backspace", "Backspace", 8)
      strict.equal(await page.evaluate(`${element(editor)}.value`), "")
    }
    await run.verifyTelemetryOff(page)
    return { undecided, short, decision: await events(page) }
  }
  const calibration = await run.open(width, height)
  const { undecided, short, decision } = await calibrate(calibration).finally(() => calibration.close())
  const target = checkDestination(undecided, "focus", run.deviceID, id)
  for (const item of roster) {
      const key = `${prefix}-${String(item.number).padStart(3, "0")}-${item.id}`
      const proof: Record<string, unknown> = { build: run.build, destination: item, width, height, safeArea: [9, 12] }
      const initial = await blankTargets(run.debugPort)
      const page = await run.open(width, height)
      const observer = await observePhone(page, run, initial).catch(async (error: unknown) => {
        await page.close()
        throw error
      })
      try {
        await tracePhone(page)
        await page.setReducedMotion(true)
        await enter(page, item, run, id)
        await waitForDestination(page, item.id)
        const targetID = item.id === "focus" ? id : null
        const expected = { ...target, sessionID: targetID }
        const boundary = await settledReads(observer, item.id, expected)
        proof.beforeFrame = boundary
        const start = await inspectPhone(page)
        proof.start = start
        strict.deepEqual(start.safeArea, [9, 0, 12, 0], "The selected document lost its mobile safe-area override")
        strict.deepEqual(checkDestination(start, item.id, run.deviceID, targetID), expected)
        if (item.id === "focus") {
          proof.undecided = undecided
          proof.undecidedShort = short
          proof.decision = decision
          checkLayout(undecided, "focus", width, height, 12)
          checkComposerTargets(undecided)
          for (const state of short) {
            const frame = state.frame
            strict.deepEqual(checkDestination(frame, "focus", run.deviceID, id), target)
            strict.equal(state.editing, true, "Resizing must preserve the focused draft")
            strict.deepEqual(frame.frame, { x: 0, y: 0, width: state.width, height: state.height })
            strict.deepEqual(frame.safeArea, [0, 0, 0, 0])
            strict.equal(frame.overflow, 0)
            checkComposerTargets(frame)
            strict.deepEqual(frame.issues, { small: [], overlaps: [], escaped: [], exposed: [], labels: [], unnamed: [] })
          }
        }
        proof.media = await checkPassiveEntry(page, boundary.history)
        proof.audit = await audit(page, start)
        if (width === 390) proof.original = await captureDestination(page, evidence, key, start)
        const end = await ends(page, width, height, start)
        if (end) {
          proof.end = end
          strict.deepEqual(checkDestination(end, item.id, run.deviceID, targetID), expected)
          proof.endAudit = await audit(page, end)
          if (width === 390) proof.endOriginal = await captureDestination(page, evidence, key + "-end", end)
        }
        const header = await page.evaluate(`document.querySelector('.phone__header')?.innerText`)
        proof.header = header
        if (item.id === "search") strict(await page.evaluate(`Boolean(${element(searchBox)})`))
        if (item.id !== "search") {
          const expected = item.id === "focus" ? "Connected transcript" : (headings.get(item.id) ?? item.title)
          strict(
            typeof header === "string" && header.includes(expected),
            `Expected header ${expected}, got ${JSON.stringify(header)}`,
          )
        }
        strict(
          await page.evaluate(`Boolean(document.querySelector('.phone__scroll')?.innerText.trim())`),
          "No rendered content",
        )
        const labels = decodeArray((value) => String(value))(start.specimenLabels)
        for (const specimen of item.specimens)
          strict(labels.includes(specimen), `Missing ${item.id} specimen: ${specimen}`)
        checkLayout(start, item.id, width, height, 12)
        if (end) checkLayout(end, item.id, width, height, 12)
        if (!headings.has(item.id) && !["focus", "search"].includes(item.id)) {
          await tap(page, named("Back"))
          await current(page, "search")
          strict.equal(await page.evaluate(`${element(searchBox)}.value`), item.title)
        }
        proof.afterVisit = await settledReads(observer, item.id, expected, boundary)
        rows.push({ id: item.id, status: "passed", record: key + ".json" })
      } catch (cause) {
        const reason = cause instanceof Error ? cause.message : "Unknown layout failure"
        failures.push({ id: item.id, reason })
        rows.push({ id: item.id, status: "failed", record: key + ".json" })
        proof.failure = reason
        if (!proof.start) proof.observed = await inspectPhone(page).catch(() => null)
        if (!proof.original) proof.observedImage = await evidence.capture(page, key + "-failed").catch(() => null)
      } finally {
        proof.network = observer.trace
        proof.duplicates = observer.duplicates()
        await observer.close().finally(async () => {
          proof.events = await events(page).catch(() => null)
          await evidence.record(key, proof).finally(() => page.close())
        })
      }
  }
  const after = await matrixScope(run, id)
  const final = await run.scopeReceipt(after)
  await evidence.record(prefix + "-matrix", {
    build: run.build, target, expected: 159, rows, failures, before, after, scopeProof: { before: initial, after: final },
  })
  await run.assertUnchanged(initial, final)
  strict.deepEqual(
    rows.map((row) => row.id),
    roster.map((item) => item.id),
  )
  strict.equal(
    failures.length,
    0,
    `${failures.length}/159 layouts failed at ${prefix}: ${JSON.stringify(failures.slice(0, 5))}`,
  )
}
