import { afterAll, beforeAll, expect, test } from "bun:test"
import { lstat, readFile, realpath, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, isAbsolute, join, resolve, sep } from "node:path"
import { MutationClass, remoteDescriptors } from "@ycoding-ai/remote"
import { caseLimit, decodeArray, decodeNumber, decodeRecord, decodeString, type Page, settled, until } from "./cdp"
import {
  current,
  drag,
  editor,
  element,
  idle,
  input,
  named,
  nav,
  openResult,
  openSearch,
  point,
  ready,
  screen,
  searchBox,
  tab,
  tabs,
  tap,
} from "./phone-connected-actions"
import { checkDestination, dimensions, events, inspectPhone, phoneAudit, startEvidence, tracePhone, type Evidence, type PhoneAudit } from "./phone-connected-evidence"
import { exerciseLayouts, scopeState } from "./phone-connected-layouts"
import { blankTargets, observePhone, type PhoneObserver } from "./phone-connected-observer"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"
import { sheetBoundary, sheetReads } from "./phone-connected-sheet-reads"

let run: PhoneRuntime
let evidence: Evidence
let audit: PhoneAudit
let first: string
let second: string
const firstTitle = "Connected transcript"
const secondTitle =
  "ตรวจสอบพื้นที่ทำงาน ภาษาไทย · A long session title with a single continuously-wrapped-word-for-narrow-phones"
const draft = "Keep 🌱 ร่างข้อความ"
const session = (id: string) => `document.querySelector('.phone [data-session-id="${id}"]')`
const label = (title: string) => `document.body.innerText.includes(${JSON.stringify(title)})`

beforeAll(async () => {
  sheetInputs = await loadSheetInputs()
  const frozen = decodeRecord(await Bun.file(join(tmpdir(), "source.json")).json())
  audit = await phoneAudit(process.env.YCODING_PHONE_RENDER_AUDIT, frozen)
  run = await startPhoneRuntime()
  try {
    evidence = await startEvidence(run)
    if (sheetInputs.privateDir) {
      const evidenceRoot = await realpath(evidence.directory)
      const privateRoot = sheetInputs.privateDir
      if (
        privateRoot === evidenceRoot ||
        privateRoot.startsWith(evidenceRoot + sep) ||
        evidenceRoot.startsWith(privateRoot + sep)
      ) {
        throw new Error("YCODING_PHONE_PRIVATE_INPUTS must be separate from the evidence directory")
      }
    }
    first = await run.create(firstTitle)
    second = await run.create(secondTitle)
    const page = await run.open()
    try {
      await ready(page, run.url())
      await run.verifyTelemetryOff(page)
    } finally {
      await page.close()
    }
  } catch (error) {
    await run.close()
    throw error
  }
}, 360_000)

afterAll(async () => {
  await run?.close()
}, 180_000)

async function visit(url: string, name: string, check: (page: Page) => Promise<void>) {
  const page = await run.open()
  try {
    await tracePhone(page)
    if (["focus", "sheets", "swipe"].includes(name)) await page.setSafeAreaInsets(9, 12)
    await ready(page, url)
    await check(page)
    await evidence.record(name + "-events", { events: await events(page), outcome: "passed" })
  } catch (cause) {
    await evidence
      .record(name + "-failure", {
        build: run.build,
        observed: await inspectPhone(page),
        events: await events(page),
        image: await evidence.capture(page, name + "-failure"),
      })
      .catch((capture: unknown) => {
        console.error("Additional failure while recording connected diagnostics:", capture)
      })
    throw cause
  } finally {
    await page.close()
  }
}

async function selected(page: Page) {
  await until(page, label(firstTitle))
  const actual = await page.evaluate(`({
    screen:${screen} ?? null,
    id:new URLSearchParams(location.search).get('session_id'),
    roots:document.querySelectorAll('.phone[data-phone-screen]').length,
    nav:document.querySelectorAll('${nav}').length,
    editor:Array.from(document.querySelectorAll('textarea')).filter(t => t.getClientRects().length).map(t=>t.getAttribute('aria-label')),
    desktop:document.querySelectorAll('.workspace__scroll,.top-bar__switcher').length
  })`)
  expect(actual).toEqual({ screen: "focus", id: first, roots: 1, nav: 0, editor: ["Message YCoding"], desktop: 0 })
}

test(
  "Connected phone authenticates the private relay, restores the same device and reads the exact live session",
  async () => {
    expect(await run.absent(first)).toBe(false)
    expect(await run.absent(`ses_${crypto.randomUUID().replaceAll("-", "")}`)).toBe(true)
    const child = await run.create("Child placement", first)
    expect(await run.api("session.get", child)).toMatchObject({
      id: child,
      parentID: first,
      location: { directory: run.cwd },
    })
    await run.restart()
    expect(await run.api("session.get", first)).toMatchObject({ id: first, title: firstTitle })
    await visit(run.url(first), "live-session", async (page) => {
      await until(page, label(firstTitle))
      const details = await page.evaluate(`(async () => {
      const response = await fetch('/api/me?relay=5', {redirect:'error'})
      const data = await response.json()
      return {status:response.status, devices:data.devices.map(d=>[d.id,d.status,d.online]),
        session:new URLSearchParams(location.search).get('session_id'), origin:location.origin,
        title:${label(firstTitle)}, unrelated:${label(secondTitle)}}
    })()`)
      expect(details).toEqual({
        status: 200,
        devices: [[run.deviceID, "active", true]],
        session: first,
        origin: run.origin,
        title: true,
        unrelated: false,
      })
      await evidence.record("live-session", { build: run.build, child, first, second, observed: details })
    })
  },
  caseLimit,
)

test(
  "Connected phone opens Home, not the desktop shell, with five independent roots and a 72px bar",
  async () => {
    await visit(run.url(), "roots", async (page) => {
      const actual = await page.evaluate(`(() => {
      const bar = ${element(nav)}, host = document.querySelector('.phone[data-phone-screen]')
      return {roots:document.querySelectorAll('.phone[data-phone-screen]').length, screen:host?.dataset.phoneScreen ?? null,
        labels:Array.from(bar?.querySelectorAll('button,a') ?? [],n=>n.innerText.trim()),
        selected:bar?.querySelector('[aria-current=page]')?.innerText.trim() ?? null,
        height:bar?.getBoundingClientRect().height ?? null,
        desktop:document.querySelectorAll('.workspace__scroll,.top-bar__switcher').length}
    })()`)
      expect(actual).toEqual({ roots: 1, screen: "home", labels: tabs, selected: "Home", height: 72, desktop: 0 })
      await tab(page, "Chats", "sessions")
      await until(page, `Boolean(${session(first)} && ${session(second)})`)
      expect(await page.evaluate(`${session(first)}.innerText.includes(${JSON.stringify(firstTitle)})`)).toBe(true)
      await tab(page, "Runs", "team")
      await tab(page, "Meet", "meet")
      await tab(page, "Explore", "explore")
      const scroll = element(".phone__scroll")
      await page.wheel(200, 390, 0, 1200)
      await until(page, `${scroll}.scrollTop > 0`)
      await idle(page)
      const top = await page.evaluate(`${scroll}.scrollTop`, decodeNumber)
      await tab(page, "Home", "home")
      await tab(page, "Explore", "explore")
      expect(await page.evaluate(`${scroll}.scrollTop`)).toBe(top)
      await evidence.record("roots", { actual, scroll: top })
    })
  },
  caseLimit,
)

test(
  "Connected phone opens a real Session deep link with one editable 52px composer and no tab bar",
  async () => {
    await visit(run.url(first), "focus", async (page) => {
      await selected(page)
      const geometry = await page.evaluate(`(() => {
      const field = ${element(editor)}, attach = ${named("Attach")}, voice = ${named("Voice")}
      const row = [...document.querySelectorAll('.phone *')].reverse().find(e=>e.contains(attach) && e.contains(voice) && e.contains(field))
      const r = row.getBoundingClientRect(), left = attach.getBoundingClientRect(), right = voice.getBoundingClientRect()
      return {horizontal:[r.left,innerWidth-r.right],height:r.height,attach:[left.width,left.height],voice:[right.width,right.height],
        aligned:left.top === right.top && right.top === r.top,editable:!field.disabled && !field.readOnly}
    })()`)
      expect(geometry).toEqual({
        horizontal: [20, 20],
        height: 52,
        attach: [52, 52],
        voice: [52, 52],
        aligned: true,
        editable: true,
      })
      await input(page, editor, draft)
      expect(await page.evaluate(`Boolean(${named("Send")})`)).toBe(true)
      await page.pressEscape()
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      await evidence.state(page, "focus", "compose")
      await evidence.record("focus", { geometry, sessionID: first })
    })
  },
  caseLimit,
)

test(
  "Connected phone Explore and search expose the full inventory, including unmapped screens, with no eager actions",
  async () => {
    await visit(run.url(), "explore", async (page) => {
      await current(page, "home")
      await tab(page, "Explore", "explore")
      const options = `Array.from(document.querySelectorAll('button[data-destination]'), n => [n.dataset.destination, n.innerText.trim()])`
      expect(await page.evaluate(options)).toEqual(evidence.destinations.map((item) => [item.id, item.title]))
      await openSearch(page)
      await input(page, searchBox, "quota")
      expect(await page.evaluate(options)).toEqual([["quota", "Provider quotas"]])
      await openResult(page, "quota", "Provider quotas")
      await tap(page, named("Back"))
      await current(page, "search")
      expect(await page.evaluate(`${element(searchBox)}.value`)).toBe("quota")
      await tap(page, named("Back"))
      await current(page, "explore")
      await openSearch(page)
      await input(page, searchBox, "no-match-ไทย")
      expect(await page.evaluate(options)).toEqual([])
      expect(await page.evaluate(label("No matching screens"))).toBe(true)
      await page.pressEscape()
      await current(page, "explore")
      expect(await run.api("session.get", first)).toMatchObject({ id: first, title: firstTitle })
    })
  },
  caseLimit,
)

test(
  "Connected phone keeps the draft and exact selection through rotation, keyboard resize and both mode boundaries",
  async () => {
    await visit(run.url(first), "rotation", async (page) => {
      await selected(page)
      const initial = await page.evaluate(`${element(editor)}.value`, decodeString)
      if (initial === "") await input(page, editor, draft)
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      await tap(page, element(editor))
      const selection = [2, 12, "backward"] as const
      await page.evaluate(`${element(editor)}.setSelectionRange(...${JSON.stringify(selection)})`)
      const readSelection = `field => [field.selectionStart, field.selectionEnd, field.selectionDirection]`
      expect(await page.evaluate(`(${readSelection})(${element(editor)})`)).toEqual(selection)
      const history: unknown[] = []
      const origin = await page.evaluate("performance.timeOrigin")
      for (const [width, height, mobile] of [
        [320, 568, true],
        [430, 932, true],
        [844, 390, true],
        [390, 844, true],
        [390, 487, true],
        [767, 600, true],
        [768, 600, false],
        [768, 599, true],
        [1366, 900, false],
        [390, 844, true],
      ] as const) {
        await page.setMobileViewport(width, height)
        await until(
          page,
          `getComputedStyle(document.documentElement).getPropertyValue('--yc-phone-layout').trim() === '${mobile ? 1 : 0}' && Boolean(document.querySelector('${mobile ? editor : ".top-bar__switcher"}'))`,
        )
        await idle(page)
        const state = await page.evaluate(`(() => {
        const fields = [...document.querySelectorAll('textarea')].filter(t=>t.getClientRects().length && !t.closest('[inert]'))
        const field = fields[0]
        return {inner:[innerWidth,innerHeight],document:document.documentElement.clientWidth,visual:[visualViewport.width,visualViewport.height],
          host:document.querySelector('.phone')?.getBoundingClientRect().width ?? null, id:new URLSearchParams(location.search).get('session_id'),
          editors:fields.length, selection:field && (${readSelection})(field), draft:field?.value,
          active:document.querySelectorAll('.phone[data-phone-screen]').length, origin:performance.timeOrigin}
      })()`)
        history.push(state)
        if (width === 844 || height === 487)
          await evidence.state(page, "focus", width === 844 ? "landscape" : "keyboard")
        expect(state).toEqual({
          inner: [width, height],
          document: width,
          visual: [width, height],
          host: mobile ? width : null,
          id: first,
          editors: 1,
          selection,
          draft,
          active: mobile ? 1 : 0,
          origin,
        })
      }
      await evidence.record("rotation", history)
    })
  },
  caseLimit,
)

test(
  "Connected phone sheets preserve the draft, cancel drags, respect the 64px boundary and return focus",
  async () => {
    await visit(run.url(first), "sheets", async (page) => {
      await selected(page)
      if ((await page.evaluate(`${element(editor)}.value`)) === "") await input(page, editor, draft)
      const trigger = named("Attach")
      const dialog = element("dialog[open]")
      const open = async () => {
        await tap(page, trigger)
        await idle(page)
        expect(
          await page.evaluate(
            `Array.from(document.querySelectorAll('dialog[open]'),node=>node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent.trim())`,
          ),
        ).toEqual(["Add context"])
      }
      const closed = async () => {
        await idle(page)
        expect(
          await page.evaluate(
            `({closed:!${dialog},focus:document.activeElement === ${trigger},draft:${element(editor)}.value})`,
          ),
        ).toEqual({ closed: true, focus: true, draft })
      }
      await open()
      await evidence.state(page, "focus", "sheet-attach")
      const y = await page.evaluate(
        `(${dialog}.querySelector('.overlay__surface') ?? ${dialog}).getBoundingClientRect().top + 12`,
        decodeNumber,
      )
      await drag(page, 195, y, 0, 80, true)
      expect(await page.evaluate(`Boolean(${dialog})`)).toBe(true)
      await drag(page, 195, y, 0, 64)
      expect(await page.evaluate(`Boolean(${dialog})`)).toBe(true)
      await drag(page, 195, y, 0, 65)
      await closed()
      await open()
      await tap(page, named("Close Add context"))
      await closed()
      await open()
      await page.touch("touchStart", 12, 20)
      await page.touch("touchEnd")
      await closed()
    })
  },
  caseLimit,
)

test(
  "Connected phone chat swipe reveals only the selected row action and does not navigate or write",
  async () => {
    await visit(run.url(), "swipe", async (page) => {
      await current(page, "home")
      await tab(page, "Chats", "sessions")
      await until(page, `Boolean(${session(first)} && ${session(second)})`)
      const original = await run.api("session.get", first)
      const row = await point(page, session(first))
      const reveal = named("Remove", `[data-session-id="${first}"]`)
      for (const [dx, dy, cancel] of [
        [-50, 0, false],
        [-51, 47, false],
        [-70, 0, true],
      ] as const) {
        await drag(page, row.x, row.y, dx, dy, cancel)
        expect(await page.evaluate(`Boolean(${reveal})`)).toBe(false)
      }
      await drag(page, row.x, row.y, -51, 0)
      await current(page, "sessions")
      expect(
        await page.evaluate(
          `Array.from(document.querySelectorAll('[data-session-id]')).filter(n=>Array.from(n.querySelectorAll('button')).some(b=>b.getClientRects().length && b.innerText.trim()==='Remove')).map(n=>n.dataset.sessionId)`,
        ),
      ).toEqual([first])
      expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(0)
      await evidence.state(page, "sessions", "swipe")
      expect(await run.api("session.get", first)).toEqual(original)
      expect(await run.absent(second)).toBe(false)
    })
  },
  caseLimit,
)

test(
  "Connected phone back gesture pops one layer only inside 48px and beyond 68px with under 50px drift",
  async () => {
    await visit(run.url(), "back", async (page) => {
      await current(page, "home")
      await tab(page, "Explore", "explore")
      await openSearch(page)
      await input(page, searchBox, "quota")
      await openResult(page, "quota", "Provider quotas")
      for (const [x, dx, dy, cancel] of [
        [48, 69, 0, false],
        [47, 68, 0, false],
        [47, 69, 50, false],
        [47, 69, 0, true],
      ] as const) {
        await drag(page, x, 350, dx, dy, cancel)
        await current(page, "quota")
      }
      await drag(page, 47, 350, 69, 0)
      await current(page, "search")
      expect(await page.evaluate(`${element(searchBox)}.value`)).toBe("quota")
    })
  },
  caseLimit,
)

test(
  "Connected phone has an active production service worker, same build, installable manifest and private offline fallback",
  async () => {
    await visit(run.url(first), "service-worker", async (page) => {
      await until(page, label(firstTitle))
      await until(page, `navigator.serviceWorker.controller?.state === 'activated'`)
      const status = await page.evaluate(String.raw`(async () => {
      const worker=navigator.serviceWorker.controller
      const version = await new Promise(resolve => {
        function receive(e) {
          if(e.source !== worker || e.data?.type !== 'ycoding:build') return
          navigator.serviceWorker.removeEventListener('message',receive)
          resolve(e.data.build)
        }
        navigator.serviceWorker.addEventListener('message',receive)
        worker.postMessage({type:'ycoding:build'})
      })
      const info = await fetch(document.querySelector('link[rel=manifest]').href).then(r=>r.json())
      const entries=(await Promise.all((await caches.keys()).map(async key=>(await (await caches.open(key)).keys()).map(request=>new URL(request.url))))).flat()
      const privatePaths=entries.filter(url=>/^\/(?:api|auth|moq|ws|oauth|\.well-known|remote)(?:\/|$)/.test(url.pathname) && !(url.pathname === '/remote' && !url.search)).map(url=>url.pathname)
      const remote = await caches.match('/remote')
      const hash = remote && Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',await remote.arrayBuffer())).slice(0,8), b=>b.toString(16).padStart(2,'0')).join('')
      return {version,script:worker.scriptURL,manifest:[info.id,info.display,info.start_url],privatePaths,hash}
    })()`)
      expect(status).toEqual({
        version: run.build,
        script: run.origin + "/sw.js",
        manifest: ["/remote", "standalone", "/remote"],
        privatePaths: [],
        hash: run.build,
      })
      expect(await page.installabilityErrors()).toEqual([])
      await page.setOffline(true)
      await page.navigate(run.url(first))
      await until(page, `document.readyState === 'complete' && !navigator.onLine`)
      expect(
        await page.evaluate(
          `({controller:navigator.serviceWorker.controller?.state,online:navigator.onLine,origin:location.origin,remote:location.pathname,permission:document.featurePolicy?.allowsFeature('microphone')})`,
        ),
      ).toEqual({
        controller: "activated",
        online: false,
        origin: run.origin,
        remote: "/remote/session",
        permission: false,
      })
      expect(await page.evaluate(label(firstTitle))).toBe(false)
      await page.setOffline(false)
      await ready(page, run.url(first))
      await until(page, label(firstTitle))
      await evidence.record("service-worker", status)
    })
  },
  caseLimit,
)

const sheetCases = [
  { key: "spaces", origin: "home", title: "Switch workspace" },
  { key: "manage", origin: "focus", title: "Session actions" },
  { key: "message", origin: "focus", title: "Message actions" },
  { key: "source", origin: "meet", title: "Audio source" },
  { key: "trace", origin: "focus", title: "Completed steps" },
  { key: "run", origin: "focus", title: "Run details" },
] as const

type Sheet = (typeof sheetCases)[number]
const dialog = "dialog[open]"
const body = ".phone__page"
type SheetInputs = {
  otherText: string
  messageText: string
  shellCommand: string
  shellOutput: string
  attachmentName: string
  attachmentUri: string
  inspectCommand: string
  privateMode: boolean
  privateDir: string | null
}

const defaultOtherText = "Keep this separate message out of the sheet"
const defaultMessageText = "Keep the attached note in the queue · ทดสอบ"
const defaultShellCommand = "printf 'sheet-%s' completed"
const defaultShellOutput = "sheet-completed"
const defaultAttachmentName = "local-draft.txt"
const defaultAttachmentUri = "data:text/plain;base64,TG9jYWw="

let sheetInputs: SheetInputs = {
  otherText: defaultOtherText,
  messageText: defaultMessageText,
  shellCommand: defaultShellCommand,
  shellOutput: defaultShellOutput,
  attachmentName: defaultAttachmentName,
  attachmentUri: defaultAttachmentUri,
  inspectCommand: `Inspect command ${defaultShellCommand}`,
  privateMode: false,
  privateDir: null,
}

async function assertPrivateMode(path: string, expectDirectory: boolean) {
  const info = await lstat(path)
  if (expectDirectory ? !info.isDirectory() : !info.isFile()) {
    throw new Error("Private phone input path must be an unlinked file or directory of the expected type")
  }
  if (process.getuid && info.uid !== process.getuid()) {
    throw new Error("Private phone input path must be owned by the current user")
  }
  if ((info.mode & 0o077) !== 0) {
    throw new Error("Private phone input path must not be accessible to group or other users")
  }
  return info
}

async function loadPrivateText(dir: string, name: string) {
  const path = join(dir, name)
  await assertPrivateMode(path, false)
  const text = await readFile(path, "utf8")
  if (text.length === 0) throw new Error(`Private phone input ${name} must be non-empty`)
  if (text.endsWith("\n") || text.endsWith("\r")) {
    throw new Error(`Private phone input ${name} must not have a trailing newline`)
  }
  return text
}

async function loadSheetInputs(): Promise<SheetInputs> {
  const rawDir = process.env.YCODING_PHONE_PRIVATE_INPUTS
  if (!rawDir) return sheetInputs
  if (!isAbsolute(rawDir)) throw new Error("YCODING_PHONE_PRIVATE_INPUTS must be an absolute path")
  await assertPrivateMode(rawDir, true)
  const privateDir = await realpath(rawDir)
  const repoRoot = await realpath(resolve(import.meta.dir, "../../.."))
  if (privateDir === repoRoot || privateDir.startsWith(repoRoot + sep)) {
    throw new Error("YCODING_PHONE_PRIVATE_INPUTS must live outside the repository")
  }
  const otherText = await loadPrivateText(privateDir, "other.txt")
  const messageText = await loadPrivateText(privateDir, "message.txt")
  const attachmentPath = process.env.YCODING_PHONE_ATTACHMENT
  if (!attachmentPath || !isAbsolute(attachmentPath)) {
    throw new Error("Set YCODING_PHONE_ATTACHMENT to an absolute path of a small public repo file")
  }
  const attachmentInfo = await lstat(attachmentPath)
  if (!attachmentInfo.isFile() || attachmentInfo.size === 0 || attachmentInfo.size > 65_536) {
    throw new Error("YCODING_PHONE_ATTACHMENT must be an unlinked regular file between 1 and 65536 bytes")
  }
  const attachmentBytes = await readFile(attachmentPath)
  const attachmentName = basename(attachmentPath)
  const attachmentUri = `data:text/plain;base64,${attachmentBytes.toString("base64")}`
  const shellCommand = process.env.YCODING_PHONE_SHELL_COMMAND
  if (shellCommand !== "uname -m") {
    throw new Error("Set YCODING_PHONE_SHELL_COMMAND to 'uname -m' for private phone sheet runs")
  }
  const probe = Bun.spawnSync(["uname", "-m"], { stdout: "pipe", stderr: "pipe" })
  if (probe.exitCode !== 0) throw new Error("Failed to read actual uname -m output")
  const shellOutput = new TextDecoder().decode(probe.stdout).replace(/\r?\n$/, "")
  if (shellOutput.length === 0) throw new Error("Actual uname -m output was empty")
  return {
    otherText,
    messageText,
    shellCommand,
    shellOutput,
    attachmentName,
    attachmentUri,
    inspectCommand: `Inspect command ${shellCommand}`,
    privateMode: true,
    privateDir,
  }
}

function redactPrivate(value: unknown, secrets: readonly string[]): unknown {
  const ordered = secrets.filter((item) => item.length > 0).sort((a, b) => b.length - a.length)
  if (ordered.length === 0) return value
  if (typeof value === "string") {
    return ordered.reduce((acc, secret) => acc.replaceAll(secret, "[redacted-private-input]"), value)
  }
  if (Array.isArray(value)) return value.map((item) => redactPrivate(item, ordered))
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(value)) out[k] = redactPrivate(v, ordered)
    return out
  }
  return value
}

async function disposeCapture(original: { path: string; sha256: string; width: number; height: number }) {
  await rm(join(evidence.directory, original.path), { force: true })
  return { ...original, disposed: true }
}

const message = (id: string) => `.phone__page [data-message-id="${id}"]`
const nextMessage = () => `msg_${crypto.randomUUID().replaceAll("-", "")}`

async function sheetScope(page: Page, id: string) {
  const history = decodeRecord(await run.api("session.snapshot", id))
  expect(history.session).toMatchObject({ id, location: { directory: run.cwd } })
  const scope = await scopeState(run, id, history)
  const interaction = decodeRecord(await run.api("session.interaction.status", id))
  const pending = decodeArray(decodeRecord)(await run.api("session.pending.list", id))
  const meetingHistory = await run.meetingHistory()
  const media = await page.evaluate(
    `(async () => ({
    microphone:(await navigator.permissions.query({name:'microphone'})).state,
    elements:document.querySelectorAll('audio,video,[autoplay]').length,
    speaking:speechSynthesis.speaking
  }))()`,
    decodeRecord,
  )
  return {
    ...scope,
    interaction,
    meetingHistory,
    pending,
    media,
    workspace: decodeRecord(decodeRecord(history.session).location).directory,
    epoch: decodeString(history.sourceEpoch),
    messages: decodeArray(decodeRecord)(history.messages),
  }
}

function triggerFor(sheet: Sheet, id: string) {
  if (sheet.key === "spaces") return named("Switch workspace", body)
  if (sheet.key === "manage") return named("More", ".phone__header")
  if (sheet.key === "source") return named("Choose audio source", body)
  if (sheet.key === "run") return named("Run details", ".phone__header")
  if (sheet.key === "message") return element(`${message(id)} [data-message-menu]`)
  return named("Activity", message(id))
}

async function sheetOrigin(sheet: Sheet, page: Page, observer: PhoneObserver, sessionID: string, targetID: string) {
  await ready(page, sheet.origin === "focus" ? run.url(sessionID) : run.url())
  await page.setSafeAreaInsets(9, 12)
  await current(page, sheet.origin === "focus" ? "focus" : "home")
  if (sheet.origin === "focus") {
    await until(page, `Boolean(${element(editor)} && !${element(editor)}.disabled)`)
    await settled(
      () => Promise.resolve(observer.selected(sessionID)),
      () => "Expected the selected Session live on one device",
    )
    expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe(sessionID)
    if (sheet.key === "message") {
      const other = nextMessage()
      expect(
        await run.api("session.prompt", sessionID, {
          id: other,
          text: sheetInputs.otherText,
          delivery: "queue",
          resume: false,
        }),
      ).toMatchObject({ id: other, sessionID, delivery: "queue", type: "user" })
      await until(page, `${element(message(other))}?.innerText.includes(${JSON.stringify(sheetInputs.otherText)})`)
      const receipt = await run.api("session.prompt", sessionID, {
        id: targetID,
        text: sheetInputs.messageText,
        delivery: "queue",
        resume: false,
        files: [{ uri: sheetInputs.attachmentUri, name: sheetInputs.attachmentName }],
      })
      expect(receipt).toMatchObject({ id: targetID, sessionID, delivery: "queue", type: "user" })
      await until(page, `${element(message(targetID))}?.innerText.includes(${JSON.stringify(sheetInputs.messageText)})`)
      expect(await page.evaluate(`Boolean(${named("Download " + sheetInputs.attachmentName, message(targetID))})`)).toBe(true)
      await settled(
        () => Promise.resolve(observer.delivered(targetID) && observer.delivered(other)),
        () => "The queued message did not arrive on the live Session track",
      )
    }
    if (sheet.key === "trace") {
      await until(page, `${element(message(targetID))}?.innerText.includes(${JSON.stringify(sheetInputs.shellOutput)})`)
      expect(await page.evaluate(`Boolean(${named(sheetInputs.inspectCommand, message(targetID))})`)).toBe(true)
      expect(await page.evaluate(`Boolean(${triggerFor(sheet, targetID)})`)).toBe(true)
    }
    if ((await page.evaluate(`${element(editor)}.value`)) === "") await input(page, editor, draft)
    expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
    if (await page.evaluate(`document.activeElement === ${element(editor)}`)) await page.pressEscape()
  } else {
    await until(page, `Boolean(document.querySelector('.phone-workspace__device[data-online=true]'))`)
    await settled(
      () => Promise.resolve(observer.active().includes("index")),
      () => "The device index did not attach",
    )
    if (sheet.origin === "meet") {
      await tab(page, "Meet", "meet")
      await until(
        page,
        `Boolean(${triggerFor(sheet, targetID)}) && !document.querySelector('.phone__page [aria-busy=true]')`,
      )
    }
  }
  await settled(
    () =>
      Promise.resolve(
        observer.trace.some((event) => event.event === "request" && event.operation === "workspace.list"),
      ),
    () => "No workspace request on the private device",
  )
  await idle(page)
}

async function anchor(page: Page, trigger: string) {
  return page.evaluate(
    `(() => {
    const reader=document.querySelector('.phone__scroll'), field=${element(editor)}
    const owner = reader.inert ? window.__phoneSheetOpener.deref() : ${trigger}
    if (!owner?.isConnected) throw Error('Missing sheet opener')
    if (!reader.inert) window.__phoneSheetOpener = new WeakRef(owner)
    const rect=reader.getBoundingClientRect(), target=owner.getBoundingClientRect()
    return {origin:performance.timeOrigin,route:location.pathname+location.search+location.hash, screen:${screen}, deviceID:new URLSearchParams(location.search).get('device_id'), sessionID:new URLSearchParams(location.search).get('session_id'),
      position:reader.scrollTop, target:target ? [target.x,target.y,target.width,target.height] : null,
      messages:[...reader.querySelectorAll('[data-message-id]')].flatMap(n=>{
        const r=n.getBoundingClientRect();return r.y<rect.bottom && r.bottom>rect.top ? [[n.dataset.messageId,r.y-rect.y]] : []
      }),draft:field ? [field.value,field.selectionStart,field.selectionEnd] : null}
  })()`,
    decodeRecord,
  )
}

function decodeRectContainsCenter(item: Record<string, unknown>) {
  const visible = decodeArray(decodeNumber)(item.visibleBox)
  const x = decodeNumber(item.x) + decodeNumber(item.width) / 2
  const y = decodeNumber(item.y) + decodeNumber(item.height) / 2
  return x >= visible[0]! && y >= visible[1]! && x < visible[0]! + visible[2]! && y < visible[1]! + visible[3]!
}

function assertSheet(
  sheet: Sheet,
  frame: Record<string, unknown>,
  width: number,
  height: number,
  targetID: string,
  shellID: unknown,
) {
  expect(frame).toMatchObject({
    screen: sheet.origin,
    dialog: sheet.title,
    roots: 1,
    desktop: 0,
    online: true,
    overflow: 0,
    safeArea: [9, 0, 12, 0],
    viewport: {
      width,
      height,
      documentWidth: width,
      visualWidth: width,
      visualHeight: height,
      scale: 1,
      dpr: 3,
      coarse: true,
    },
  })
  const layer = decodeRecord(frame.sheet)
  const panel = decodeRecord(layer.surface)
  const top = decodeNumber(panel.y)
  expect(layer).toMatchObject({
    dialogs: 1,
    modal: true,
    focused: true,
    closeCount: 1,
    title: sheet.title,
    font: "20px",
    radii: ["27px", "27px"],
    handle: { width: 38, height: 4, offset: 10, hit: true },
    surface: { x: 0, width, height: height - top },
    header: { x: 0, y: top, width, height: 70 },
    body: { x: 0, y: top + 70, width },
    padding: 22,
    inset: 12,
    offset: 0,
    overflow: 0,
    containment: "contain",
    scrim: { x: 0, y: 0, width, height: top, hit: true },
    close: { x: width - 57, y: top + 20, width: 48, height: 48 },
  })
  expect(top).toBeGreaterThan(9)
  expect(layer.fill).toBe(frame.theme === "dark" ? "rgb(24, 25, 34)" : "rgb(255, 255, 255)")
  const controls = decodeArray(decodeRecord)(frame.controls)
  expect(controls.filter((item) => item.name === `Close ${sheet.title}` && item.hit && !item.disabled)).toHaveLength(1)
  expect(
    controls.filter(
      (item) => item.layer !== "sheet" || !item.name || decodeNumber(item.width) < 44 || decodeNumber(item.height) < 44,
    ),
  ).toEqual([])
  expect(frame.issues).toMatchObject({ small: [], overlaps: [], escaped: [], labels: [], unnamed: [] })
  expect(
    controls.filter((item) => item.visibleBox && !item.disabled && !item.hit && decodeRectContainsCenter(item)),
  ).toEqual([])
  const rows = decodeArray(decodeRecord)(layer.rows)
  for (const row of rows) expect(row).toMatchObject({ x: 12, width: width - 24, height: 58 })
  const names = controls.map((item) => item.name)
  if (sheet.key === "source") {
    expect(names).toEqual(["Close Audio source", "Meeting tab", "System audio", "Microphone", "Paste meeting link"])
    expect(controls.find((item) => item.name === "Microphone")).toMatchObject({ role: "switch", checked: "false" })
    expect(rows).toHaveLength(4)
  }
  if (sheet.key === "spaces") {
    expect(names).toContain("Add workspace")
    expect(controls.filter((item) => decodeString(item.description ?? "").split(" · ")[0] === run.cwd)).toHaveLength(1)
  }
  if (sheet.key === "message") {
    expect(layer.excerpt).toBe(sheetInputs.messageText)
    expect(names).toEqual(["Close Message actions", "Copy message", "Pending prompts", "Export"])
  }
  if (sheet.key === "trace") {
    expect(layer.details).toEqual([{ messageID: targetID, shellID }])
    expect(names).toEqual(["Close Completed steps", sheetInputs.inspectCommand])
    expect(controls.find((item) => item.name === sheetInputs.inspectCommand)).toMatchObject({
      owner: { "shell-id": shellID, "message-id": targetID },
      description: `${decodeString(shellID)} · Exit 0`,
      disabled: false,
    })
  }
  if (sheet.key === "run") {
    for (const name of [
      "Board",
      "Timeline",
      "Team & processes",
      "Captured changes",
      "Find in conversation",
      "More tools",
    ])
      expect(names).toContain(name)
    expect(names).not.toContain("Stop run")
  }
  if (sheet.key === "manage")
    for (const name of [
      "Rename",
      "Fork from a message",
      "Share",
      "Move",
      "Export",
      "Pin",
      "Archive",
      "Remove from workspace",
      "Delete permanently",
    ])
      expect(names).toContain(name)
  return layer
}

async function messagePoint(page: Page, id: string) {
  return page.evaluate(
    `(() => {
    const node=${element(message(id) + " .phone-prompt__bubble p")}, range=document.createRange()
    range.selectNodeContents(node)
    const rect=range.getClientRects()[0], bubble=node.closest('.phone-prompt__bubble')
    if(!rect || rect.width<32)throw Error('Missing selectable message area')
    const r=bubble.getBoundingClientRect()
    const actions=Array.from(bubble.querySelectorAll('button,a,input,textarea,[role=button]'),n=>n.getBoundingClientRect())
    for(let y=Math.round(r.top+20);y<r.bottom-16;y+=4)for(let x=Math.round(r.right-28);x>r.left+16;x-=4){
      if(actions.some(b=>x+12>=b.left-24 && x<=b.right+24 && y>=b.top-24 && y<=b.bottom+24))continue
      if([0,6,7,12].every(dx=>document.elementFromPoint(x+dx,y)===bubble))return {x,y,left:rect.left+1,top:rect.top+rect.height/2}
    }
    throw Error('No exposed hold area clear of message controls')
  })()`,
    decodeRecord,
  )
}

async function selectionDoesNotOpen(page: Page, id: string) {
  const text = element(message(id) + " .phone-prompt__bubble p")
  const start = await messagePoint(page, id)
  const left = decodeNumber(start.left)
  const top = decodeNumber(start.top)
  const from = (await events(page)).length
  await page.mouse("mouseMoved", left, top)
  await page.mouse("mousePressed", left, top)
  await page.mouse("mouseMoved", left + 30, top, true)
  await page.mouse("mouseReleased", left + 30, top)
  const selected = `(() => {
    const selection=getSelection(),node=${text}
    return !selection.isCollapsed && node.contains(selection.anchorNode) && node.contains(selection.focusNode) && selection.toString().length>0
  })()`
  await until(page, selected)
  const touch = (await events(page)).length
  await page.touch("touchStart", decodeNumber(start.x), decodeNumber(start.y))
  try {
    await page.evaluate(`new Promise(resolve=>setTimeout(()=>resolve(true),600))`)
    expect(await page.evaluate(`Boolean(${element(dialog)})`)).toBe(false)
  } finally {
    await page.touch("touchCancel")
  }
  await idle(page)
  const observed = await events(page)
  const segment = observed.slice(touch)
  expect(segment.find((e) => e.action === "touchstart")).toMatchObject({ selected: true, messageID: id, bubble: true })
  expect(segment.filter((e) => e.action === "modal" || e.action === "click")).toEqual([])
  expect(segment.some((e) => e.action === "touchcancel")).toBe(true)
  await page.mouse("mousePressed", left, top)
  await page.mouse("mouseReleased", left, top)
  await until(page, `getSelection().isCollapsed && !${element(dialog)}`)
  return { from, touch, end: observed.length }
}

async function holdMessage(page: Page, observer: PhoneObserver, id: string) {
  const start = await messagePoint(page, id)
  const x = decodeNumber(start.x)
  const y = decodeNumber(start.y)
  for (const gesture of ["cancel", "multiple", "outside", "inside"] as const) {
    const prior = (await events(page)).length
    const travel = gesture === "inside" ? 6 : 7
    const release = gesture === "inside" || gesture === "outside"
    if (gesture === "multiple") {
      await observer.contacts("touchStart", [
        { x, y, id: 1 },
        { x: x + 12, y, id: 2 },
      ])
    } else {
      await page.touch("touchStart", x, y)
    }
    try {
      if (gesture === "cancel") await page.touch("touchCancel")
      if (release) await page.touch("touchMove", x + travel, y)
      await page.evaluate(`new Promise(resolve=>setTimeout(()=>resolve(true),600))`)
      expect(await page.evaluate(`${element(dialog)}?.getAttribute('aria-label') ?? null`)).toBe(
        gesture === "inside" ? "Message actions" : null,
      )
    } finally {
      if (release) await page.touch("touchEnd")
      if (gesture === "multiple") await observer.contacts("touchCancel", [])
    }
    await idle(page)
    const press = (await events(page)).slice(prior)
    const touches = press.filter((event) => event.action === "touchstart")
    expect(touches[0]?.messageID).toBe(id)
    expect(touches[0]?.bubble).toBe(true)
    if (gesture === "multiple") expect(touches.some((e) => e.touches === 2)).toBe(true)
    if (!release) expect(press.some((event) => event.action === "touchcancel")).toBe(true)
    if (release) {
      const end = press.find((e) => e.action === "touchend")
      expect(end).toMatchObject({ messageID: id, x: x + travel, y })
      expect(decodeNumber(end?.stamp) - decodeNumber(touches[0]?.stamp)).toBeGreaterThanOrEqual(540)
    }
    const opened = press.filter((event) => event.action === "modal")
    expect(opened).toHaveLength(gesture === "inside" ? 1 : 0)
    if (gesture === "inside") {
      expect(decodeNumber(opened[0]?.atMs) - decodeNumber(touches[0]?.stamp)).toBeGreaterThanOrEqual(540)
      expect(await page.evaluate(`${element(dialog)}.querySelector('.phone-excerpt')?.innerText`)).toBe(
        sheetInputs.messageText,
      )
    }
    expect(press.filter((event) => event.action === "click")).toEqual([])
  }
}

async function measureSheets(
  sheet: Sheet,
  page: Page,
  observer: PhoneObserver,
  sessionID: string,
  targetID: string,
  proof: Record<string, unknown>,
) {
  const key = sheet.key
  const trigger = triggerFor(sheet, targetID)
  const close = named(`Close ${sheet.title}`, dialog)
  const images: Record<string, unknown> = {}
  proof.images = images
  const capture = async (phase: string) => {
    const frame = await inspectPhone(page)
    const render = await audit(page, frame)
    const rawOriginal = await evidence.capture(page, `layer-${key}-${phase}`)
    const original =
      sheetInputs.privateMode && key === "message" ? await disposeCapture(rawOriginal) : rawOriginal
    images[phase] = { frame, original, audit: render }
    return frame
  }
  const samples: Record<string, unknown>[] = []
  proof.samples = samples
  const anchorBefore = await point(page, trigger)
  expect(anchorBefore.width).toBeGreaterThanOrEqual(44)
  expect(anchorBefore.height).toBeGreaterThanOrEqual(44)
  if (key === "trace") expect(anchorBefore.height).toBe(46)
  if (key === "source") expect(anchorBefore).toEqual({ x: 195, y: 326, width: 318, height: 50 })
  proof.trigger = anchorBefore
  const preserved = await anchor(page, trigger)
  proof.anchor = preserved
  if (sheet.origin === "focus") {
    expect(preserved).toMatchObject({ deviceID: run.deviceID, sessionID })
    expect(decodeArray((value) => value)(preserved.draft)[0]).toBe(draft)
  }
  const baseline = await capture("before")
  expect(baseline.safeArea).toEqual([9, 0, 12, 0])
  expect(baseline).toMatchObject({ screen: sheet.origin, dialog: null, theme: "dark", reducedMotion: false })
  if (sheet.origin === "focus") expect(baseline.sessionID).toBe(sessionID)
  if (key === "trace") {
    const scoped = decodeArray(decodeRecord)(baseline.controls).filter(
      (node) => decodeRecord(node.owner)["message-id"] === targetID,
    )
    for (const title of [sheetInputs.inspectCommand, "Activity"]) {
      const matches = scoped.filter((item) => item.name === title)
      expect(matches).toHaveLength(1)
      expect(matches[0]).toMatchObject({ owner: { "shell-id": proof.shellID }, disabled: false, hit: true })
    }
  }
  if (key === "message") {
    proof.selection = await selectionDoesNotOpen(page, targetID)
    expect(await anchor(page, trigger)).toEqual(preserved)
  }
  proof.eventStart = (await events(page)).length
  const mark = async (phase: string, opened: boolean, expected = preserved) => {
    await idle(page)
    const check = await page.evaluate(
      `({
      atMs:performance.now(),dialogs:[...document.querySelectorAll('dialog[open]')].map(d=>d.getAttribute('aria-label')),
      inert:document.querySelector('.phone__scroll').inert,
      focused:document.activeElement===${trigger},inside:${element(dialog)}?.contains(document.activeElement)??false
    })`,
      decodeRecord,
    )
    const measured = await anchor(page, trigger)
    const visible = await page.evaluate(
      `(() => {
      const layer=${element(dialog)},pane=layer?.querySelector('.overlay__body')
      return {screen:${screen},focus:document.activeElement?.getAttribute('aria-label')??null,
        scrollTop:pane?.scrollTop??null, title:layer?.querySelector('h2')?.innerText??null,
        excerpt:pane?.querySelector('.phone-excerpt')?.innerText??null,
        details:[...(pane?.querySelectorAll('[data-message-id][data-shell-id]')??[])].map(n=>({messageID:n.dataset.messageId,shellID:n.dataset.shellId}))}
    })()`,
      decodeRecord,
    )
    const cursor = (await events(page)).length
    samples.push({ phase, ...check, anchor: measured, cursor, visible })
    expect(visible).toMatchObject({
      screen: sheet.origin,
      title: opened ? sheet.title : null,
      excerpt: opened && key === "message" ? sheetInputs.messageText : null,
      details: opened && key === "trace" ? [{ messageID: targetID, shellID: proof.shellID }] : [],
    })
    expect(check.dialogs).toEqual(opened ? [sheet.title] : [])
    expect(check.inert).toBe(opened)
    expect(check.inside).toBe(opened)
    expect(check.focused).toBe(!opened)
    expect(measured).toEqual(expected)
  }
  const open = async (phase: string, expected = preserved) => {
    await tap(page, trigger)
    await mark(phase, true, expected)
  }
  await open("open")
  if (key === "spaces")
    await until(
      page,
      `Array.from(document.querySelectorAll('dialog[open] button')).some(b=>b.getAttribute('aria-description')?.includes(${JSON.stringify(run.cwd)}))`,
    )
  const frame = await capture("opened")
  const layer = assertSheet(sheet, frame, 390, 844, targetID, proof.shellID)
  const grip = decodeNumber(decodeRecord(layer.surface).y) + 12
  await drag(page, 195, grip, 0, 80, true)
  await mark("cancel", true)
  await drag(page, 195, grip, 0, 64)
  await mark("boundary", true)
  await drag(page, 195, grip, 0, 65)
  await mark("drag", false)
  await open("open-close")
  await tap(page, close)
  await mark("close", false)
  await open("open-scrim")
  const scrim = decodeRecord(decodeRecord((await inspectPhone(page)).sheet).scrim)
  await page.touch("touchStart", 195, decodeNumber(scrim.height) / 2)
  await page.touch("touchEnd")
  await mark("scrim", false)
  await open("open-escape")
  await page.pressEscape()
  await mark("escape", false)
  if (key === "message") {
    await holdMessage(page, observer, targetID)
    await mark("hold", true)
    await page.pressEscape()
    await mark("hold-escape", false)
  }
  const restored = await capture("after")
  expect(restored).toMatchObject({ screen: sheet.origin, dialog: null, theme: "dark", scroll: baseline.scroll })
  await page.setColorScheme("light")
  await page.setReducedMotion(true)
  await page.setMobileViewport(320, 568)
  await page.setSafeAreaInsets(9, 12)
  await until(page, `document.documentElement.dataset.theme==='light' && innerWidth===320 && innerHeight===568`)
  await idle(page)
  await point(page, trigger)
  const narrow = await anchor(page, trigger)
  proof.compactAnchor = narrow
  expect(narrow).toMatchObject({
    origin: preserved.origin,
    route: preserved.route,
    deviceID: preserved.deviceID,
    sessionID: preserved.sessionID,
    screen: preserved.screen,
    draft: preserved.draft,
  })
  await capture("compact")
  await open("open-narrow", narrow)
  const compact = await capture("narrow")
  expect(compact).toMatchObject({ theme: "light", reducedMotion: true })
  const small = assertSheet(sheet, compact, 320, 568, targetID, proof.shellID)
  const extent = decodeNumber(small.extent)
  if (key === "manage") expect(extent).toBeGreaterThan(0)
  if (extent > 0) {
    const box = decodeRecord(small.body)
    const scroller = element("dialog[open] .overlay__body")
    await page.wheel(160, decodeNumber(box.y) + decodeNumber(box.height) / 2, 0, extent + 568)
    await until(page, `Math.abs(${scroller}.scrollTop-${extent})<=1`)
    await mark("scroll", true, narrow)
    const end = await capture("end")
    const data = decodeRecord(end.sheet)
    expect(decodeNumber(data.offset)).toBeCloseTo(extent, 0)
    expect(data.header).toEqual(small.header)
    expect(data.close).toEqual(small.close)
  }
  await tap(page, close)
  await mark("close-narrow", false, narrow)
  const returned = await capture("restored")
  expect(returned).toMatchObject({ screen: sheet.origin, dialog: null, theme: "light", reducedMotion: true })
  const observed = (await events(page)).slice(decodeNumber(proof.eventStart))
  const clicks = observed.filter((event) => event.action === "click")
  expect(clicks.map((event) => event.dialog)).toEqual([
    null,
    null,
    sheet.title,
    null,
    sheet.title,
    null,
    null,
    sheet.title,
  ])
  expect(observed.filter((e) => e.action === "modal").map((e) => e.dialog)).toEqual(
    Array.from({ length: key === "message" ? 6 : 5 }, () => sheet.title),
  )
}

for (const sheet of sheetCases) {
  test(
    `Connected phone layer ${sheet.key}: ${sheet.title} dismisses without changing the selected work`,
    async () => {
      const sessionID =
        sheet.key === "message" || sheet.key === "trace" ? await run.create(`Local sheet ${sheet.key}`) : first
      const targetID = nextMessage()
      const proof: Record<string, unknown> = { sheet, build: run.build, sessionID, deviceID: run.deviceID }
      if (sheet.key === "message" || sheet.key === "trace") proof.targetID = targetID
      const initial = await blankTargets(run.debugPort)
      const page = await run.open()
      try {
        await tracePhone(page, true)
        await page.setReducedMotion(false)
        if (sheet.key === "trace") {
          const previous = nextMessage()
          await run.api("session.shell", sessionID, { id: previous, command: sheetInputs.shellCommand })
          await run.api("session.shell", sessionID, { id: targetID, command: sheetInputs.shellCommand })
          const transcript = decodeArray(decodeRecord)(
            decodeRecord(await run.api("session.snapshot", sessionID)).messages,
          )
          expect(transcript.map((row) => row.id)).toEqual([previous, targetID])
          const completed = transcript.find((row) => row.id === targetID)
          expect(completed).toMatchObject({
            id: targetID,
            type: "shell",
            status: "exited",
            command: sheetInputs.shellCommand,
            exit: 0,
            ...(sheetInputs.privateMode ? {} : { output: { output: sheetInputs.shellOutput } }),
          })
          if (sheetInputs.privateMode) {
            const actualOutput = decodeString(decodeRecord(completed?.output).output)
            expect(actualOutput.replace(/\r?\n$/, "")).toBe(sheetInputs.shellOutput)
          }
          const shellID = decodeString(completed?.shellID)
          expect(shellID.length).toBeGreaterThan(0)
          expect(shellID).not.toBe(targetID)
          expect(shellID).not.toBe(transcript.find((row) => row.id === previous)?.shellID)
          proof.shellID = shellID
        }
        const observer = await observePhone(page, run, initial)
        try {
          await sheetOrigin(sheet, page, observer, sessionID, targetID)
          const before = await sheetScope(page, sessionID)
          const previousScope = await run.scopeReceipt(before)
          proof.beforeScope = previousScope
          proof.before = before
          expect(before.sessions.filter((row) => row[0] === sessionID)).toHaveLength(1)
          expect(before.device).toMatchObject({ deviceID: run.deviceID, relayOrigin: run.origin })
          expect(before.watermark).toMatchObject({ aggregateID: sessionID })
          if (before.meetingHistory.exit === 0) expect(before.meetingHistory.meetings).toEqual([])
          if (before.meetingHistory.exit === 1)
            expect(before.meetingHistory.unavailable).toBe("Enable Meeting with ycoding-runtime serve --meeting")
          expect(before.media).toMatchObject({ elements: 0, speaking: false })
          expect(before.media.microphone).not.toBe("granted")
          expect(["prompt", "denied"]).toContain(decodeString(before.media.microphone))
          expect(["unavailable", "stopped"]).toContain(decodeString(before.interaction.state))
          if (sheet.key === "message") {
            expect(before.pending).toHaveLength(2)
            expect(before.pending.find((row) => row.id === targetID)).toMatchObject({
              id: targetID,
              sessionID,
              type: "user",
              delivery: "queue",
              data: {
                text: sheetInputs.messageText,
                files: [{ name: sheetInputs.attachmentName, content: { type: "managed" } }],
              },
            })
          }
          const target = checkDestination(await inspectPhone(page), sheet.origin, run.deviceID, sheet.origin === "focus" ? sessionID : null)
          const boundary = await sheetBoundary(observer)
          const start = boundary.count
          proof.start = start
          proof.beforeFrame = boundary
          proof.tracksBefore = observer.active()
          proof.startReads = sheetReads(sheet.key, sheet.origin, target, observer.trace, observer.active(), start, before.pending)
          try {
            await measureSheets(sheet, page, observer, sessionID, targetID, proof)
          } finally {
            const after = await sheetScope(page, sessionID)
            proof.after = after
            const nextScope = await run.scopeReceipt(after)
            proof.afterScope = nextScope
            await run.assertUnchanged(previousScope, nextScope)
          }
          proof.events = await events(page)
          proof.afterVisit = await sheetBoundary(observer)
          proof.reads = sheetReads(sheet.key, sheet.origin, target, observer.trace, observer.active(), start, before.pending)
          const initialRequests = observer.trace.slice(0, start).filter((event) => event.event === "request")
          const inScope = observer.trace.slice(start).filter((event) => event.event === "request")
          const mutations = (entry: Record<string, unknown>) =>
            remoteDescriptors.find((op) => op.diagnosticName === entry.operation)?.mutation !== MutationClass.READ
          expect(initialRequests.some((entry) => entry.operation === "workspace.list")).toBe(true)
          expect(initialRequests.filter((entry) => entry.operation === "notice.subscribe")).toHaveLength(1)
          if (sheet.origin === "focus")
            expect(
              initialRequests.some((entry) => entry.operation === "session.snapshot" && entry.sessionID === sessionID),
            ).toBe(true)
          expect(initialRequests.filter(mutations).filter((entry) => entry.operation !== "notice.subscribe")).toEqual(
            [],
          )
          expect(inScope.filter(mutations)).toEqual([])
          expect(inScope.filter((entry) => entry.operation === "session.attachment.read")).toEqual([])
          expect(
            inScope.filter((entry) => entry.operation === "session.snapshot" || entry.operation === "session.messages"),
          ).toEqual([])
          expect(
            observer.trace
              .slice(start)
              .filter(
                (event) =>
                  event.event === "close" || event.event === "carrierClose" || event.event === "socketError" ||
                  (["unsubscribe", "publishDone", "trackFailed"].includes(decodeString(event.event)) &&
                    (event.track === "index" || event.track === `session/${sessionID}/live`)),
              ),
          ).toEqual([])
          expect(observer.generation()).toBe(1)
          expect(observer.active()).toContain("index")
          expect(observer.duplicates()).toEqual([])
          if (sheet.origin === "focus") expect(observer.selected(sessionID)).toBe(true)
          proof.active = observer.active()
          expect(proof.active).toEqual(proof.tracksBefore)
          proof.outcome = "passed"
        } finally {
          proof.network = observer.trace
          proof.duplicates = observer.duplicates()
          await observer.close()
        }
      } catch (error) {
        proof.outcome = "failed"
        proof.failure = error instanceof Error ? error.message.slice(0, 2048) : "Sheet check failed"
        await inspectPhone(page)
          .then(async (observed) => {
            proof.observed = observed
            const rawImage = await evidence.capture(page, `layer-${sheet.key}`)
            proof.image =
              sheetInputs.privateMode && sheet.key === "message" ? await disposeCapture(rawImage) : rawImage
          })
          .catch((capture: unknown) => {
            console.error("Additional failure while recording a phone sheet:", capture)
          })
        throw error
      } finally {
        proof.events ??= await events(page).catch(() => null)
        const recorded =
          sheetInputs.privateMode && sheet.key === "message"
            ? decodeRecord(redactPrivate(proof, [sheetInputs.otherText, sheetInputs.messageText]))
            : proof
        await evidence.record(`layer-${sheet.key}`, recorded).finally(() => page.close())
      }
    },
    caseLimit,
  )
}

for (const [width, height] of dimensions) {
  test(`Phone matrix ${width}x${height}: 157 destinations, Explore and search at both scroll ends`, async () => {
    await run.close()
    const local = await startPhoneRuntime()
    try {
      expect(local.build).toBe(run.build)
      expect(local.version).toBe(run.version)
      const selected = await local.create(firstTitle)
      await local.create(secondTitle)
      await exerciseLayouts(local, evidence, audit, selected, width, height)
    } finally {
      await local.close()
    }
  }, 900_000)
}
