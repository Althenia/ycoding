import { expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, settled, until } from "./cdp"
import { startRelayDouble } from "../test/relay-double"
import { accountedTask } from "../test/usage-fixture"
import { blankTargets, observePhone } from "./phone-connected-observer"
import { idle, named, point, tap } from "./phone-connected-actions"
import { mkdir, mkdtemp, readFile, readdir, rm, stat } from "node:fs/promises"
import { tmpdir } from "node:os"
import { imageFixture } from "./image-result-fixture"
import { videoFixture } from "./video-result-fixture"
import { join } from "node:path"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

const dist = process.env.YCODING_WEB_VERIFY_DIST ?? new URL("../dist", import.meta.url).pathname
if (!dist.startsWith("/")) throw new Error("YCODING_WEB_VERIFY_DIST must be an absolute build directory.")

const participant = (sessionID: string) => ({ sessionID, title: sessionID, location: { directory: "/work" }, state: "idle", lastActivity: 5, pending: [] })
const summary = { id: "cgrp_1", name: "Atlas", revision: 1, active: true, masterSessionID: "ses_a", memberCount: 1, settings: { concurrency: 2 }, time: { created: 1, updated: 9 } }
const detail = { ...summary, master: participant("ses_a"), members: [participant("ses_b")] }
const catalog = { agents: [{ id: "god", name: "God", mode: "primary", hidden: false }, { id: "builder", name: "Builder", mode: "primary", hidden: false }, { id: "fail-helper", name: "Fail helper", mode: "subagent", hidden: false }], models: [{ providerID: "openai", id: "gpt-5", name: "GPT-5", variants: ["low", "high"] }], defaultModel: { providerID: "openai", id: "gpt-5" }, commands: [], skills: [], references: [], resources: [] }

async function harness(width: number, height: number, project = false, surfaces = false, holdPrompt = false, image?: Awaited<ReturnType<typeof imageFixture>>, video?: ReturnType<typeof videoFixture>) {
  let failedSearch = false
  const emptySearch = Promise.withResolvers<void>()
  const relay = await startRelayDouble({
    advertisedSessions: ["ses_a", "ses_b"],
    moqAttachments: !!image,
    messages: image ? { ses_a: image.messages, ses_b: image.saves, ses_child: image.messages } : video ? { ses_a: video.messages, ses_b: video.invalid } : undefined,
    handler: async (request) => {
      if (video && request.operation.startsWith("session.artifact.")) return video.handler(request)
      if (image && request.operation === "session.attachment.read") {
        if (request.sessionID !== "ses_a" || request.input?.digest !== image.digest) return { ok: false, code: "forbidden", message: "Not this Session’s image" }
        return { wire: (peer, dispatch) => peer.asset(dispatch, image.data, "image/png", true) }
      }
      if (holdPrompt && request.operation === "session.prompt") return "silent"
      if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
      if (request.operation === "session.interaction.capabilities" && request.sessionID === "ses_a") return {
        ok: true, value: { data: { machine: "Studio Mac",
          capabilities: { accessibility: "missing", screenRecording: "missing", helperAttended: "unknown", extensionAttended: "unknown" },
          destinations: { planner: { kind: "off" }, visual: { kind: "off" } },
        } },
      }
      if (request.operation === "catalog.get") return { ok: true, value: catalog }
      if ((surfaces || holdPrompt) && request.operation === "session.snapshot" && request.sessionID === "ses_a") {
        const model = { providerID: "openai", id: "gpt-5" }
        return { ok: true, value: { sourceEpoch: "epoch_1", session: { id: "ses_a", title: "Session A", model, time: { created: 1, updated: 4 } }, messages: [
          { id: "msg_user", type: "user", text: "Update the file", time: { created: 1, consumed: 2 } },
          { id: "msg_assistant", type: "assistant", agent: "god", model, content: [{ type: "text", text: "Updated the file." }], tokens: { input: 24_000, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, diagnostics: { contextLimit: 128_000 }, time: { created: 3, completed: 4 } },
        ], watermark: { type: "log.synced", aggregateID: "ses_a", seq: 0 } } }
      }
      if (surfaces && request.operation === "session.capturedChanges.list") return { ok: true, value: { data: [{ placementMessageID: "msg_assistant", path: "src/app.ts", additions: 2, deletions: 1, status: "modified", files: [{ path: "src/app.ts", additions: 2, deletions: 1, status: "modified", diff: "@@ -1 +1,2 @@\n-const old = 1\n+const next = 2\n+export { next }" }] }] } }
      if ((surfaces || image && request.sessionID === "ses_b") && request.operation === "session.subagent.list") return {
        ok: true,
        value: {
          data: [{
            sessionID: "ses_child", parentID: image ? "ses_b" : "ses_a", description: "Inspect file", agent: "builder",
            model: catalog.defaultModel, background: true, state: "running", revision: 1, time: { created: 1, updated: 2 },
          }],
          summary: { total: 1, active: 1, running: 1, waiting: 0 },
          cursor: {},
        },
      }
      if (surfaces && request.operation === "session.taskCosts") return { ok: true, value: { data: { tasks: [accountedTask("ses_child")], total: accountedTask("ses_child").total, history: "retained" } } }
      if (surfaces && request.operation === "session.team.economics") return { ok: true, value: { data: [{ sessionID: "ses_child", cost: 0.25, tokens: { input: 10, output: 5, reasoning: 2, cache: { read: 3, write: 0 } }, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2_000, cacheRead: 3, cacheWrite: 0 }] } }
      if (surfaces && request.operation === "session.team.shell.list") return { ok: true, value: { data: [] } }
      if (surfaces && request.operation === "session.side-chat.list") return { ok: true, value: { data: [], cursor: {} } }
      if (surfaces && request.operation === "incident.report") return { ok: true, value: { data: { rows: [], groups: 0 } } }
      if (surfaces && request.operation === "incident.recent") return { ok: true, value: { data: { items: [] } } }
      if (surfaces && request.operation === "usage.dashboard") {
        const total = { logical: 0, physical: 0, helpers: 0, continued: 0, fallback: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } }
        const report = (slot: unknown) => ({ group: typeof slot === "object" && slot !== null ? Reflect.get(slot, "group") : "day", rows: [], total, rowCount: 0 })
        return { ok: true, value: { data: { status: "ready", asOf: Date.now(), revision: "fixture", summary: total, live: { asOf: Date.now(), active: 0, streaming: 0, models: [], history: [] }, quota: { status: "ready", providers: [{ providerID: "openai", label: "Codex", status: "available", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [{ id: "week", label: "Weekly", unit: "percent", used: 40, limit: 100 }] }], forecast: { asOf: Date.now(), localScope: "backend", localRates: [], quotas: [] } }, daily: report(request.input?.daily), monthly: report(request.input?.monthly), breakdown: report(request.input?.breakdown) } } }
      }
      if (request.operation === "session.review.list") return { ok: true, value: { data: [] } }
      if (request.operation === "coordination.list") return { ok: true, value: { data: project ? [summary] : [] } }
      if (request.operation === "coordination.board" && request.input?.groupID === summary.id) return {
        ok: true,
        value: { data: {
          groupID: summary.id,
          nodes: [
            { sessionID: "ses_a", title: detail.master.title, role: "master", state: "idle" },
            { sessionID: "ses_b", title: detail.members[0]!.title, role: "member", state: "idle" },
          ],
          tasks: [],
          handoffs: [],
          reviews: [],
        } },
      }
      if (request.operation === "coordination.get") return { ok: true, value: { data: detail } }
      if (request.operation === "coordination.settings") return { ok: true, value: { data: { enabled: true, categories: ["question", "permission", "review"] } } }
      if (request.operation === "session.attachment.upload" && typeof request.input?.uploadID === "string") return { ok: true, value: { uri: `ycoding-upload://${request.input.uploadID}` } }
      if (request.operation === "fs.find") {
        if (request.input?.query === "empty") {
          await emptySearch.promise
          return { ok: true, value: { files: [] } }
        }
        if (request.input?.query === "fail" && !failedSearch) {
          failedSearch = true
          return { ok: false, code: "invalid_message", message: "Search failed" }
        }
        const path = request.input?.query === "fail" ? "src/fail.ts" : "src/file.ts"
        return { ok: true, value: { files: [{ path, uri: `file:///work/${path}`, kind: "file" }] } }
      }
      return "default"
    },
    fallback: async (request) => {
      const pathname = new URL(request.url).pathname
      const path = pathname.startsWith("/remote") || pathname === "/" ? "/index.html" : pathname
      const file = Bun.file(`${dist}${path}`)
      return await file.exists() ? new Response(file) : new Response("Not found", { status: 404 })
    },
  })
  const browser = await launchBrowser(executable!, width, height).catch(async (error: unknown) => {
    await relay.stop()
    throw error
  })
  const page = await browser.openPage().catch(async (error: unknown) => {
    await browser.close().finally(relay.stop)
    throw error
  })
  const phone = width < 768
  const composer = phone ? ".phone-compose" : ".composer-resident:not([inert])"
  const editor = `document.querySelector('${composer} .composer__input')`
  const send = `document.querySelector('${composer} [aria-label="${phone ? "Send" : "Send prompt"}"]:not([disabled])')`
  const scroll = phone ? ".phone__scroll" : ".workspace__scroll"
  const close = async () => {
    emptySearch.resolve()
    await page.close().finally(() => browser.close()).finally(relay.stop)
  }
  const wait = async (expression: string) => {
    for (let i = 0; i < 200; i++) {
      if (await page.evaluate(`Boolean(${expression})`)) return
      await Bun.sleep(30)
    }
    throw new Error(`Timed out: ${expression}`)
  }
  const open = async () => {
    if (phone) await page.setMobileViewport(width, height)
    await page.injectOnNewDocument(`localStorage.setItem('ycoding.remote.view', 'focus')`)
    await page.navigate(`${relay.httpURL}/remote/session?session_id=ses_a&device_id=dev_1`)
    await wait(editor)
    expect(await page.evaluate(`[!!document.querySelector('.phone'), !!document.querySelector('.composer-resident:not([inert])'), innerWidth]`)).toEqual([phone, !phone, width])
  }
  await open().catch(async (error: unknown) => {
    await close()
    throw error
  })
  const input = async (value: string) => page.evaluate(`(() => { const field=${editor}; field.value=${JSON.stringify(value)}; field.setSelectionRange(field.value.length,field.value.length); field.dispatchEvent(new InputEvent('input',{bubbles:true})); })()`)
  const waitRequest = async (operation: string) => {
    for (let i = 0; i < 200; i++) { if (relay.requests.some((request) => request.operation === operation)) return; await Bun.sleep(30) }
    throw new Error(`Timed out waiting for ${operation}`)
  }
  return { relay, browser, page, wait, waitRequest, input, release: emptySearch.resolve, close, composer, editor, scroll, send }
}

type Harness = Awaited<ReturnType<typeof harness>>

async function openSheet(h: Harness) {
  await h.wait(`!document.querySelector('.overlay--sessions-sheet')`)
  await h.page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await h.wait(`document.querySelector('.overlay--sessions-sheet[open]')`)
}

async function goTo(h: Harness, destination: string) {
  await openSheet(h)
  await h.page.evaluate(`document.querySelector('.overlay--sessions-sheet .destinations a[data-destination="${destination}"]').click()`)
}

for (const [width, height, screen] of [[1363, 936, 31], [950, 816, 43], [768, 560, 33]] as const) {
  test(`drawing tools keep their full pointer targets above screen review #${screen} at ${width}px`, async () => {
    const h = await harness(width, height)
    const page = h.page
    const click = async (expression: string) => {
      const hit = await point(page, expression)
      await page.mouse("mouseMoved", hit.x, hit.y)
      await page.mouse("mousePressed", hit.x, hit.y)
      await page.mouse("mouseReleased", hit.x, hit.y)
    }
    const count = () => page.evaluate(`document.querySelectorAll('.interaction-control__screen-ink path').length`)
    const draw = named("Draw on this page", ".interaction-idle")
    const toolbar = ".interaction-draw-tools"
    const stroke = async (y: number) => {
      await page.mouse("mousePressed", 160, y)
      await page.mouse("mouseMoved", 260, y + 45, true)
      await page.mouse("mouseReleased", 260, y + 45)
    }
    const geometry = `(() => {
      const tools = document.querySelector('${toolbar}')
      const box = tools.getBoundingClientRect()
      const review = document.querySelector('#checkBar')?.getBoundingClientRect()
      const obscured = [...tools.querySelectorAll('button')].filter(button => {
        const r = button.getBoundingClientRect()
        return !button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
      }).map(button => button.ariaLabel)
      return [review?.height ?? 0, (review?.top ?? innerHeight) - box.bottom, box.x + box.width / 2, obscured, document.documentElement.scrollWidth - innerWidth]
    })()`
    try {
      await h.wait(`document.querySelector('[data-transcript-state=empty]')`)
      await h.waitRequest("session.interaction.status")
      await h.input("Unsent note")
      await page.evaluate(`localStorage.setItem('ycoding.theme','system'); dispatchEvent(new StorageEvent('storage',{key:'ycoding.theme'}))`)
      await click(`document.querySelector('#opsNav .index-launch')`)
      await h.wait(`document.querySelector('#directory:modal')`)
      await idle(page)
      await click(`document.querySelector('#directory .jump-to[data-screen="${screen}"]')`)
      await h.wait(`location.hash === '#screen/${screen}' && !!(${draw})`)
      await idle(page)
      await click(draw)
      await h.wait(`document.querySelector('.interaction-control__screen-ink[data-pen=true]')`)
      await stroke(200)
      await stroke(260)
      expect(await count()).toBe(2)
      for (const theme of ["light", "dark"] as const) {
        await page.setColorScheme(theme)
        await page.setReducedMotion(theme === "light")
        await h.wait(`document.documentElement.dataset.theme === '${theme}' && !document.documentElement.classList.contains('theme-switching')`)
        await idle(page)
        const directory = process.env.YCODING_WEB_CAPTURE_DIR
        if (directory) {
          await mkdir(directory, { recursive: true })
          await Bun.write(join(directory, `drawing-${width}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
        }
        expect(await page.evaluate(geometry)).toEqual([46, 20, width / 2, [], 0])
        const hover = await point(page, named("Undo stroke", toolbar))
        await page.mouse("mouseMoved", hover.x, hover.y)
        await idle(page)
        expect(await page.evaluate(`Array.from(document.querySelectorAll('${toolbar} button'), button => getComputedStyle(button).color)`))
          .toEqual(["rgb(255, 223, 142)", "rgb(255, 252, 255)", "rgb(255, 252, 255)", "rgb(255, 252, 255)"])
        expect(await page.evaluate(`getComputedStyle(${named("Undo stroke", toolbar)}).backgroundColor`)).toBe("rgba(255, 255, 255, 0.15)")
      }
      await click(named("Undo stroke", toolbar))
      expect(await count()).toBe(1)
      await click(named("Clear annotations", toolbar))
      expect(await count()).toBe(0)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('${toolbar} [aria-disabled=true]'), button => getComputedStyle(button).color)`))
        .toEqual(["rgb(198, 193, 206)", "rgb(198, 193, 206)"])
      await click(named("Done drawing", toolbar))
      await h.wait(`!document.querySelector('${toolbar}') && document.activeElement === (${draw})`)
      await click(named("Exit review", "#checkBar"))
      await h.wait(`!location.hash && !document.querySelector('#checkBar')`)
      await click(draw)
      await idle(page)
      expect(await page.evaluate(geometry)).toEqual([0, 20, width / 2, [], 0])
      await page.pressEscape()
      await h.wait(`!document.querySelector('${toolbar}') && document.activeElement === (${draw})`)
      expect(await page.evaluate(`${h.editor}.value`)).toBe("Unsent note")
      expect(h.relay.requests.filter(row => /^(?:session\.(?:prompt|command|interrupt|interaction\.(?:request|preview|resume|stop|control))|telemetry\.consent\.set)$/.test(row.operation))).toEqual([])
      expect(h.relay.rejectedFrames).toEqual([])
    } finally { await h.close() }
  }, 45_000)
}

for (const [width, height, rail] of [[1363, 936, 300], [950, 816, 240]] as const) {
  for (const [screen, group, title, empty, action, next] of [
    [79, "Session tools", "Tool details", "No tool calls", "Session library", 71],
    [116, "Audio & access", "Manual takeover", "No active target", "Mac setup", 115],
  ] as const) {
    test(`wide empty entry #${screen} at ${width}: explain the prerequisite, keep the draft and link to ${action}`, async () => {
      const h = await harness(width, height)
      const page = h.page
      const enter = async (selector: string) => {
        await page.evaluate(`${selector}.focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
      }
      const suite = `document.querySelector('section.suite-page[aria-label="${group}"]')`
      const capture = async (theme: string) => {
        const directory = process.env.YCODING_WEB_CAPTURE_DIR
        if (!directory) return
        await mkdir(directory, { recursive: true })
        await Bun.write(join(directory, `entry-${width}-${screen}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
      }
      try {
        await h.wait(`document.querySelector('[data-transcript-state=empty]')`)
        await h.waitRequest("session.interaction.status")
        await page.evaluate(`localStorage.setItem('ycoding.theme','system'); dispatchEvent(new StorageEvent('storage',{key:'ycoding.theme'}))`)
        await h.input("ตรวจสอบ • unsent draft")
        await page.evaluate(`window.entries = []; window.addEventListener('ycoding-screen', event => window.entries.push(event.detail))`)
        await enter(`document.querySelector('#opsNav .index-launch')`)
        await h.wait(`document.querySelector('#directory:modal')`)
        await enter(`document.querySelector('#directory .jump-to[data-screen="${screen}"]')`)
        await h.wait(`location.hash === '#screen/${screen}' && document.querySelector('#checkBar strong')?.innerText === '${title}' && window.entries.length`)
        await idle(page)
        expect(await page.evaluate(`window.entries`)).toEqual([screen])
        expect(await page.evaluate(`${suite}?.querySelector('[role=status]')?.innerText`)).toContain(empty)
        for (const theme of ["dark", "light"] as const) {
          await page.setColorScheme(theme)
          await page.setReducedMotion(theme === "light")
          await h.wait(`document.documentElement.dataset.theme === '${theme}' && !document.documentElement.classList.contains('theme-switching')`)
          await idle(page)
          expect(await page.evaluate(`(() => {
            const section = ${suite}, button = ${named(action, ".suite-page .preferences__body")}
            const rect = button.getBoundingClientRect()
            const shown = node => !!node.getClientRects().length && !node.closest('[inert],[hidden]')
            return [document.documentElement.dataset.theme, document.activeElement === section.querySelector('h1'), section.querySelector('h1').innerText,
              section.querySelector('[aria-current=page]').innerText.trim(), section.querySelector('aside').offsetWidth,
              document.querySelector('.app__head').offsetHeight, document.querySelector('#checkBar').offsetHeight,
              document.documentElement.scrollWidth-innerWidth, button.contains(document.elementFromPoint(rect.x+rect.width/2,rect.y+rect.height/2)),
              [...document.querySelectorAll('.interaction-control,.interaction-idle,.transcript-tool,.composer-resident,.conversation-pane,#opsNav,.phone')].some(shown),
              document.body.innerText.includes('You have control')]
          })()`)).toEqual([theme, true, title, title, rail, 65, 46, 0, true, false, false])
          await capture(theme)
        }
        await page.pressKey("/", "Slash", 191, "/")
        expect(await page.evaluate(`document.activeElement.ariaLabel`)).toBe("Find a page")
        await page.pressEscape()
        await h.wait(`document.activeElement === ${suite}?.querySelector('h1')`)
        await page.pressEscape()
        await h.wait(`!location.hash && !document.querySelector('#checkBar') && !!${h.editor}`)
        expect(await page.evaluate(`[${h.editor}.value, document.activeElement.matches('.index-launch')]`)).toEqual(["ตรวจสอบ • unsent draft", true])
        await page.evaluate(`location.hash = '#screen/${screen}'`)
        await h.wait(`!!${suite}?.querySelector('[role=status]')?.innerText.includes('${empty}')`)
        await enter(named(action, ".suite-page .preferences__body"))
        await h.wait(`location.hash === '#screen/${next}' && document.querySelector('${next === 71 ? ".sessions-page" : ".mac-setup"}')?.offsetWidth`)
        expect(await page.evaluate(`window.entries`)).toEqual([screen, screen, next])
        if (screen === 116) {
          await h.wait(`document.querySelector('.mac-setup')?.innerText.includes('Accessibility')`)
          expect(await page.evaluate(`document.querySelector('.mac-setup')?.innerText`)).toContain("Screen Recording")
          expect(h.relay.requests.filter(row => row.operation === "session.interaction.capabilities").map(row => row.sessionID)).toEqual(["ses_a"])
        }
        expect(h.relay.requests.filter(row => /^(?:session\.(?:prompt|command|interrupt|interaction\.(?:request|preview|resume|stop|control))|telemetry\.consent\.set)$/.test(row.operation))).toEqual([])
        expect(h.relay.rejectedFrames).toEqual([])
      } finally { await h.close() }
    }, 45_000)
  }
}

test("the built chat keeps its transcript and retries a prompt interrupted by reconnect under its one message ID", async () => {
  const h = await harness(1440, 900, false, false, true)
  try {
    await h.wait("document.body.textContent.includes('Updated the file.')")
    await h.input("This prompt has no reply")
    await h.wait(`document.querySelector('.composer-resident:not([inert]) [aria-label="Send prompt"]:not([disabled])')`)
    await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) [aria-label="Send prompt"]').click()`)
    await h.waitRequest("session.prompt")
    h.relay.dropConnections(1012, "restart")
    await h.wait("document.body.textContent.includes('Sending')")
    expect(await h.page.evaluate("document.body.textContent.includes('Updated the file.')")).toBe(true)
    await h.wait("document.body.textContent.includes('Reconnected.')")
    expect(await h.page.evaluate("document.body.textContent.includes('This prompt has no reply')")).toBe(true)
    const sent = () => h.relay.requests.filter((request) => request.operation === "session.prompt")
    for (let i = 0; i < 200 && sent().length < 2; i++) await Bun.sleep(30)
    expect(sent().length).toBeGreaterThanOrEqual(2)
    expect(new Set(sent().map((request) => request.input?.id)).size).toBe(1)
    expect(await h.page.evaluate("[...document.querySelectorAll('article.transcript-message')].filter(item => item.textContent.includes('This prompt has no reply')).length")).toBe(1)
  } finally { await h.close() }
}, 30000)

for (const [width, height] of [[1440, 900], [390, 844]] as const) {
  test(`subscription videos: one job plays, seeks and saves the original before drafting a follow-up at ${width}`, async () => {
    const phone = width < 768
    const fixture = videoFixture(phone)
    const h = await harness(width, height, false, false, false, undefined, fixture)
    const downloads = await mkdtemp(join(tmpdir(), "ycoding-generated-video-"))
    const card = `document.querySelector('.video-result')`
    const control = (label: string) => `${card}?.querySelector('[aria-label="${label}"]')`
    const editor = h.editor
    const play = control("Play video")
    const player = `document.querySelector('dialog[open] video')`
    const sent = () => h.relay.requests.filter(request => request.operation === "session.prompt")
    const prohibited = () => h.relay.requests.filter(request => request.operation.startsWith("mcp.app.") ||
      ["session.attachment.read", "session.attachment.upload", "session.file.read", "session.file.open", "session.switchModel", "session.interrupt", "session.command"].includes(request.operation))
    const reads = (part: string) => h.relay.requests.filter(request => request.operation === "session.artifact.read" && request.input?.artifactID === fixture.prefix + part)
    const capture = async (name: string) => {
      const directory = process.env.YCODING_WEB_CAPTURE_DIR
      if (!directory) return
      await mkdir(directory, { recursive: true })
      await Bun.write(join(directory, `subscription-videos-${width}-${name}-${crypto.randomUUID()}.png`), Buffer.from(await h.page.screenshot(), "base64"))
    }
    try {
      await h.browser.allowDownloads(downloads)
      await h.page.setReducedMotion(true)
      await h.page.setCoarsePointer(phone)
      await h.wait(`document.querySelector('${phone ? ".phone-reply" : ".transcript-message--assistant"}')`)
      if (phone) await h.wait(`document.querySelector('[data-source-message="msg_result"] .phone-reply__media .video-result')`)
      expect(await h.page.evaluate(`document.querySelectorAll('.video-result[aria-label="Video job"]').length`)).toBe(1)
      await h.wait(`${control("Cancel video job")} && !${control("Cancel video job")}.disabled`)
      expect(await h.page.evaluate(`${card}.textContent`)).toContain("31%")
      await h.page.evaluate(`window.videoJob = ${card}`)
      await capture("generating")
      await h.page.evaluate(`${control("Cancel video job")}.click()`)
      expect(await h.page.evaluate(`${editor}.value`)).toBe(`Cancel video job ${fixture.jobID} with video_gen`)
      expect(sent()).toHaveLength(0)
      expect(prohibited()).toEqual([])
      expect(reads("original")).toHaveLength(0)
      expect(reads("poster")).toHaveLength(0)
      const draft = "Keep the camera motion."
      await h.input(draft)
      await h.page.evaluate(`${editor}.setSelectionRange(5, 8, 'backward')`)
      fixture.finish()
      await h.wait(`${play}?.querySelector('img')?.naturalWidth === 640 && !${play}.disabled`)
      expect(await h.page.evaluate(`${card} === window.videoJob && document.querySelectorAll('.video-result').length === 1`)).toBe(true)
      expect(await h.page.evaluate(`${card}.textContent`)).toContain("6 credits confirmed")
      expect(await h.page.evaluate(`${card}.textContent`)).toContain(phone ? "Couldn’t save the copy" : "Copy saved")
      expect(await h.page.evaluate(`${card}.outerHTML`)).not.toMatch(/private-|vid_[a-f0-9]{32}|data:video|[a-f0-9]{64}/)
      expect(reads("original")).toHaveLength(0)
      expect(reads("poster")).toHaveLength(1)
      const finishedReads = reads("status").length
      expect(finishedReads).toBeGreaterThan(1)
      const frames = `new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`
      const top = `document.querySelector('${phone ? ".phone-latest" : ".transcript-navigation__controls"} button[aria-label="Jump to top"]')`
      const latest = `document.querySelector('${phone ? ".phone-latest" : ".transcript-navigation__controls"} button[aria-label="Jump to latest"]')`
      if (!phone) await h.wait(top)
      await h.page.evaluate(`${top}?.click()`)
      await h.page.evaluate(frames)
      if (!phone) await h.wait(`${latest} && document.querySelector('${h.scroll}').scrollTop <= 1`)
      for (const theme of ["dark", "light"]) {
        if (!phone && theme === "dark") {
          await h.page.evaluate(`${latest}.click()`)
          await h.wait(`!${latest} && ${top} && (() => {
            const root = document.querySelector('${h.scroll}')
            return root.scrollHeight - root.clientHeight - root.scrollTop <= 1 && root.scrollTop >= 47
          })()`)
          await h.page.evaluate(`${play}.focus({preventScroll:true})`)
          await h.page.evaluate(frames)
          expect(await h.page.evaluate(`!${latest} && document.activeElement === ${play}`)).toBe(true)
          await h.page.evaluate(`${editor}.focus({preventScroll:true})`)
        }
        await h.page.evaluate(`localStorage.setItem('ycoding.theme','${theme}'); dispatchEvent(new StorageEvent('storage',{key:'ycoding.theme'})); document.documentElement.style.fontSize='${theme === "dark" ? 125 : 100}%'`)
        await h.wait(`document.documentElement.dataset.theme==='${theme}' && !document.documentElement.classList.contains('theme-switching')`)
        await h.page.evaluate(`document.fonts.ready.then(() => { ${play}.scrollIntoView({block:'center', behavior:'instant'}) }).then(() => ${frames})`)
        const target = await h.page.evaluate(`(() => {
          const node = ${play}, scroller = node.closest('${h.scroll}')
          if (${!phone && theme === "dark"}) scroller.scrollTop = scroller.scrollHeight - scroller.clientHeight - 47
          const box = node.getBoundingClientRect()
          window.videoOpener=node; node.focus({preventScroll:true})
          window.videoOffset=()=>node.getBoundingClientRect().top-scroller.getBoundingClientRect().top
          window.videoTop=videoOffset()
          const x=box.x+box.width/2, y=box.y+box.height/2
          return {x, y, visible: node.contains(document.elementFromPoint(x,y)),
            fits:document.documentElement.scrollWidth<=innerWidth && [...${card}.querySelectorAll('button')].every(button=>{
              const r=button.getBoundingClientRect();return !button.disabled && r.width>=44 && r.height>=44 && r.left>=0 && r.right<=innerWidth && button.scrollWidth<=button.clientWidth+1
            })}
        })()`, decodeRecord)
        expect([target.visible, target.fits]).toEqual([true, true])
        if (!phone && theme === "dark") expect(await h.page.evaluate(`(() => {
          const root = window.videoOpener.closest('${h.scroll}')
          return [root.scrollHeight - root.clientHeight - root.scrollTop, !!${latest}]
        })()`)).toEqual([47, true])
        await capture(`${theme}-poster`)
        if (phone) {
          await h.page.touch("touchStart", decodeNumber(target.x), decodeNumber(target.y))
          await h.page.touch("touchEnd")
        } else await h.page.pressKey("Enter", "Enter", 13, "\r")
        await h.wait(`${player}?.readyState >= 2`)
        expect(await h.page.evaluate(`(() => {const v=${player}, r=v.getBoundingClientRect(); return v.videoWidth===640 && v.videoHeight===360 && Math.abs(v.duration-3)<0.1 && v.controls && v.playsInline && !v.autoplay && v.src.startsWith('blob:') && r.left>=0 && r.right<=innerWidth && r.top>=0 && r.bottom<=innerHeight && v.closest('dialog').contains(document.activeElement)})()`)).toBe(true)
        await h.page.evaluate(`(async () => {const v=${player}; v.currentTime=0; v.muted=true; await v.play(); return true})()`)
        await h.wait(`${player}.currentTime>0.05`)
        await h.page.evaluate(`(() => {const v=${player}; v.pause(); v.currentTime=2; v.volume=0.5; v.muted=false})()`)
        await h.wait(`!${player}.seeking && Math.abs(${player}.currentTime-2)<0.1 && !${player}.muted && ${player}.volume===0.5`)
        await capture(`${theme}-player`)
        expect(await h.page.evaluate(`Math.abs(window.videoOffset()-window.videoTop)`, decodeNumber)).toBeLessThanOrEqual(1)
        if (theme === "light") await h.page.pressEscape()
        else await h.page.evaluate(`document.querySelector('dialog[open] .overlay__close').click()`)
        await h.wait(`!document.querySelector('dialog[open]') && document.activeElement === window.videoOpener`)
        await h.page.evaluate(frames)
        expect(await h.page.evaluate(`Math.abs(window.videoOffset()-window.videoTop)`, decodeNumber)).toBeLessThanOrEqual(1)
        if (!phone) expect(await h.page.evaluate(`!!${latest}`)).toBe(true)
      }
      expect(await readdir(downloads)).toEqual([])
      await h.page.evaluate(`${control("Download original")}.click()`)
      const saved = join(downloads, "video.mp4")
      await settled(async () => (await readdir(downloads)).includes("video.mp4") && (await stat(saved)).size === fixture.bytes.length, () => "Original MP4 download did not settle")
      expect(new Uint8Array(await Bun.file(saved).arrayBuffer())).toEqual(fixture.bytes)
      expect(await readdir(downloads)).toEqual(["video.mp4"])
      expect(reads("status")).toHaveLength(finishedReads)
      for (const [label, action] of [["Save video", "Save original"], ["Edit video", "Edit"], ["Extend video", "Extend"]] as const) {
        await h.input(draft)
        await h.page.evaluate(`${editor}.setSelectionRange(5, 8, 'backward'); ${control(label)}.click(); ${control(label)}.click()`)
        await h.page.evaluate(frames)
        expect(await h.page.evaluate(`(() => {const f=${editor}; return [f.value,f.selectionStart,f.selectionEnd,f.selectionDirection,f===document.activeElement]})()`))
          .toEqual([`${draft}\n${action} video job ${fixture.jobID} with video_gen`, 5, 8, "backward", true])
      }
      expect(sent()).toHaveLength(0)
      expect(prohibited()).toEqual([])
      await h.page.evaluate(`${h.send}.click()`)
      await h.waitRequest("session.prompt")
      expect(sent()).toHaveLength(1)
      expect(sent()[0]?.input?.text).toBe(`${draft}\nExtend video job ${fixture.jobID} with video_gen`)
      expect(sent()[0]?.input?.files).toBeUndefined()
      const url = (id: string) => `${h.relay.httpURL}/remote/session?session_id=ses_${id}&device_id=dev_1`
      await h.page.navigate(url("b"))
      await h.wait(`document.body.innerText.includes('Video result unavailable')`)
      expect(h.relay.requests.filter(row => row.operation.startsWith("session.artifact.") && row.sessionID !== "ses_a")).toEqual([])
      await h.page.navigate(url("a"))
      await h.wait(`${play}?.querySelector('img')?.naturalWidth === 640 && !${play}.disabled`)
      expect(reads("poster")).toHaveLength(2)
      expect(reads("status")).toHaveLength(finishedReads + 1)
      fixture.revoke()
      await h.page.evaluate(`${play}.click()`)
      await h.wait(`document.body.innerText.includes('Video access denied')`)
      expect(await h.page.evaluate(`!!document.querySelector('video, .video-result button:not([disabled])') || /private-/.test(document.body.innerText)`)).toBe(false)
      expect(sent()).toHaveLength(1)
      expect(prohibited()).toEqual([])
      expect(fixture.invalidRequests).toEqual([])
      expect(h.relay.rejectedFrames).toEqual([])
    } finally {
      await h.close()
      await rm(downloads, { recursive: true })
    }
  }, 60000)

  test(`subscription images: the built client reopens, downloads and references the original over v5 at ${width}`, async () => {
    const phone = width < 768
    const image = await imageFixture(phone ? "edit" : "direct")
    const h = await harness(width, height, false, false, false, image)
    const downloads = await mkdtemp(join(tmpdir(), "ycoding-generated-image-"))
    const preview = `document.querySelector('button[aria-label="Open image ${image.name}"]')`
    const attach = `document.querySelector('button[aria-label="Attach ${image.name} to draft"]')`
    const editor = h.editor
    const capture = async (name: string) => {
      const directory = process.env.YCODING_WEB_CAPTURE_DIR
      if (!directory) return
      await mkdir(directory, { recursive: true })
      await Bun.write(join(directory, `subscription-images-${width}-${name}-${crypto.randomUUID()}.png`), Buffer.from(await h.page.screenshot(), "base64"))
    }
    try {
      await h.browser.allowDownloads(downloads)
      await h.page.setReducedMotion(true)
      await h.page.setCoarsePointer(phone)
      await h.wait(`${preview}?.querySelector('img')?.naturalWidth > 0`)
      expect(await h.page.evaluate(`document.querySelector('.image-result figcaption').textContent`)).toContain(phone ? "Nano Banana" : "GPT Image")
      expect(await h.page.evaluate(`document.querySelector('.image-result figcaption').textContent`)).toContain(phone ? "Copy saved" : "Couldn’t save the copy")
      expect(await h.page.evaluate(`document.querySelector('.image-results').outerHTML`)).not.toMatch(/private-|ycoding-attachment|attachments\/sha256|data:image|[0-9a-f]{64}/)
      const top = `document.querySelector('${phone ? ".phone-latest" : ".transcript-navigation__controls"} button[aria-label="Jump to top"]')`
      const reading = `document.querySelector('${phone ? ".phone-latest" : ".transcript-navigation__controls"} button[aria-label="Jump to latest"]')`
      const frames = `new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`
      const unobscured = phone ? `(() => {
        const pane = document.querySelector('.phone__scroll'), figure = document.querySelector('[data-source-message="msg_result"] .phone-reply__media .image-result')
        const controls = [...document.querySelectorAll('.phone-latest button')]
        const composer = ${editor}, phone = document.querySelector('.phone')
        if (!pane || !figure || !phone || !composer || !controls.length) return false
        const rect = pane.getBoundingClientRect(), bounds = phone.getBoundingClientRect(), field = composer.getBoundingClientRect()
        const content = [figure, figure.querySelector('figcaption'), ...figure.querySelectorAll('button'), document.querySelector('.phone-reply__by'), document.querySelector('.phone-prompt__bubble')]
        return controls.every(button => {
          const box = button.getBoundingClientRect()
          return box.width >= 44 && box.height >= 44 && box.left >= bounds.left && box.right <= bounds.right &&
            box.top >= rect.bottom && box.bottom <= field.top && box.top >= bounds.top && box.bottom <= bounds.bottom &&
            button.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2)) && content.every(node => {
              if (!node) return false
              const r = node.getBoundingClientRect()
              return box.top >= Math.min(rect.bottom, r.bottom) || box.bottom <= r.top || box.right <= r.left || box.left >= r.right
            })
        })
      })()` : `(() => {
        const controls = document.querySelector('.transcript-navigation__controls--visible')
        if (!controls) return false
        const box = controls.getBoundingClientRect(), slot = controls.closest('.conversation-jump-slot').getBoundingClientRect()
        const figure = document.querySelector('.image-result')
        const header = figure.closest('article').querySelector('.transcript-message__head')
        const root = figure.closest('${h.scroll}'), style = getComputedStyle(root)
        const visibleEnd = root.getBoundingClientRect().bottom - (style.clipPath === 'none' ? 0 : parseFloat(style.getPropertyValue('--yc-composer-reserve')))
        return box.top >= root.getBoundingClientRect().top && box.bottom <= innerHeight &&
          (innerWidth >= 768 || box.top >= slot.top && box.bottom <= slot.bottom) &&
          [...controls.querySelectorAll('button')].every(button => {
            const r=button.getBoundingClientRect();return button.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))
          }) &&
          [figure, figure.querySelector('figcaption'), header, document.querySelector('.transcript-message__bubble')].every(item => {
            const rect = item.getBoundingClientRect()
            return box.top >= Math.min(rect.bottom, visibleEnd) || box.bottom <= rect.top || box.right <= rect.left || box.left >= rect.right
          })
      })()`
      if (phone) {
        await h.page.setMobileViewport(390, 568)
        await h.wait(`document.querySelector('.phone__scroll').scrollHeight > document.querySelector('.phone__scroll').clientHeight`)
      }
      await h.wait(top)
      await h.page.evaluate(`${top}.click()`)
      await h.wait(`${reading} && ${preview}.closest('${h.scroll}').scrollTop <= 1`)
      await h.page.evaluate(frames)
      await h.wait(unobscured)
      await h.page.evaluate(frames)
      expect(await h.page.evaluate(unobscured)).toBe(true)
      await capture("top")
      expect(await h.page.evaluate(`new Promise(resolve => {
        const started=performance.now(), sample=()=>{
          if (!${unobscured}) return resolve(false)
          if (performance.now()-started >= 250) return resolve(true)
          requestAnimationFrame(sample)
        }
        sample()
      })`)).toBe(true)
      if (phone) {
        await h.page.setMobileViewport(width, height)
        await h.wait(`innerHeight === ${height} && !document.querySelector('.phone')?.hasAttribute('data-keyboard-open')`)
      }
      for (const theme of ["dark", "light"]) {
        await h.page.evaluate(`localStorage.setItem('ycoding.theme','${theme}'); dispatchEvent(new StorageEvent('storage',{key:'ycoding.theme'})); document.documentElement.style.fontSize='${theme === "dark" ? 125 : 100}%'`)
        await h.wait(`document.documentElement.dataset.theme==='${theme}' && !document.documentElement.classList.contains('theme-switching')`)
        await h.page.evaluate(`document.fonts.ready.then(() => {
          ${preview}.scrollIntoView({block:'center',behavior:'instant'})
          document.querySelector('.image-result').scrollIntoView({block:'nearest',behavior:'instant'})
        }).then(() => ${frames})`)
        await h.wait(reading)
        await h.wait(unobscured)
        const target = await h.page.evaluate(`(() => {
          const node=${preview}; window.imageOpener=node; node.focus({preventScroll:true})
          const box=node.getBoundingClientRect(), scroller=node.closest('${h.scroll}')
          window.imageOffset=()=>node.getBoundingClientRect().top-scroller.getBoundingClientRect().top
          window.imageTop=imageOffset()
          const img=node.querySelector('img')
          return {x:box.left+box.width/2,y:box.top+box.height/2, bounded:img.naturalWidth<=480 && img.naturalHeight<=360 && img.src.startsWith('blob:') && box.width<=480 && box.height<=360,
            fits:document.documentElement.scrollWidth<=innerWidth && [...document.querySelectorAll('.image-result button')].every(button=>{
              const r=button.getBoundingClientRect(); return !button.disabled && r.width>=44 && r.height>=44 && r.left>=0 && r.right<=innerWidth && button.scrollWidth<=button.clientWidth+1 &&
                button.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))
            })}
        })()`, decodeRecord)
        expect(target.bounded).toBe(true)
        expect(target.fits).toBe(true)
        await capture(`${theme}-result`)
        expect(await h.page.evaluate(unobscured)).toBe(true)
        expect(await h.page.evaluate(`document.activeElement===imageOpener && Math.abs(imageOffset()-imageTop)<=1`)).toBe(true)
        if (phone) {
          await h.page.touch("touchStart", decodeNumber(target.x), decodeNumber(target.y))
          await h.page.touch("touchEnd")
        } else await h.page.pressKey("Enter", "Enter", 13, "\r")
        await h.wait(`document.querySelector('dialog[open][aria-label="Image: ${image.name}"] img')?.naturalWidth === 512`)
        expect(await h.page.evaluate(`document.activeElement===document.querySelector('.transcript-lightbox[open] .overlay__close') && Math.abs(imageOffset()-imageTop)<=1`)).toBe(true)
        expect(await h.page.evaluate(`(() => {
          const img=document.querySelector('.transcript-lightbox[open] img'), r=img.getBoundingClientRect()
          return img.naturalHeight===512 && img.src!==imageOpener.querySelector('img').src && getComputedStyle(img).objectFit==='contain' && r.left>=0 && r.right<=innerWidth && r.top>=0 && r.bottom<=innerHeight
        })()`)).toBe(true)
        await capture(`${theme}-original`)
        if (theme === "light") await h.page.pressEscape()
        else await h.page.evaluate(`document.querySelector('button[aria-label="Close image"]').click()`)
        await h.wait(`!document.querySelector('.transcript-lightbox[open]') && document.activeElement === imageOpener`)
        await h.page.evaluate(frames)
        expect(await h.page.evaluate(`${reading} !== null && document.activeElement === imageOpener`)).toBe(true)
        expect(await h.page.evaluate(`Math.abs(imageOffset()-imageTop)`, decodeNumber)).toBeLessThanOrEqual(1)
        expect(await h.page.evaluate(unobscured)).toBe(true)
      }
      expect(await readdir(downloads)).toEqual([])
      expect(h.relay.requests.filter(row => row.operation === "session.attachment.read")).toHaveLength(1)
      await h.page.evaluate(`document.querySelector('button[aria-label="Download ${image.name}"]').click()`)
      const saved = join(downloads, image.name)
      await settled(async () => {
        const files = await readdir(downloads)
        return files.length === 1 && files[0] === image.name && (await stat(saved)).size === image.data.byteLength
      }, () => "The original download did not finish at its stored size")
      const downloaded = new Uint8Array(await Bun.file(saved).arrayBuffer())
      expect(downloaded.byteLength).toBe(image.data.byteLength)
      expect(downloaded).toEqual(image.data)
      expect(await readdir(downloads)).toEqual([image.name])
      await h.page.navigate(`${h.relay.httpURL}/remote/session?session_id=ses_a&device_id=dev_1`)
      await h.wait(`${preview}?.querySelector('img')?.naturalWidth > 0 && ${attach} && !${attach}.disabled`)
      expect(h.relay.requests.filter(row => row.operation === "session.attachment.read")).toHaveLength(2)
      const question = "Use this as the target and preserve its shape."
      await h.input(question)
      await h.page.evaluate(`${attach}.click()`)
      await h.wait(`document.querySelector('${h.composer} img[alt="${image.name} preview"]')?.naturalWidth > 0`)
      expect(await h.page.evaluate(`${editor}.value`)).toBe(question)
      expect(await h.page.evaluate(`${editor} === document.activeElement && ${attach} === null`)).toBe(true)
      await capture("draft")
      await h.page.evaluate(`document.querySelector('button[aria-label="Remove ${image.name}"]').click()`)
      await h.wait(`${attach} && !${attach}.disabled`)
      await h.page.evaluate(`${attach}.click()`)
      const send = h.send
      await h.wait(send)
      expect(h.relay.requests.filter(row => ["session.prompt", "session.command", "session.switchModel", "session.attachment.upload"].includes(row.operation))).toEqual([])
      await h.page.evaluate(`${send}.click()`)
      await h.waitRequest("session.prompt")
      const sent = h.relay.requests.filter(row => row.operation === "session.prompt")
      expect(sent).toHaveLength(1)
      expect(sent[0]?.sessionID).toBe("ses_a")
      expect(sent[0]?.input?.text).toBe(question)
      expect(sent[0]?.input?.files).toEqual([{ name: image.name, uri: image.uri }])
      expect(h.relay.requests.filter(row => row.operation === "session.attachment.read")).toHaveLength(2)
      if (phone) {
        for (const compact of [false, true, false]) {
          if (compact) await h.page.setMobileViewport(width, height)
          if (!compact) {
            await h.page.setCoarsePointer(false)
            await h.page.setViewport(950, 816)
          }
          const container = compact ? ".phone-reply__media" : ".transcript-message--assistant"
          await h.wait(`${preview}?.closest('${container}') && ${preview}?.querySelector('img')?.naturalWidth > 0`)
          expect(h.relay.requests.filter(row => row.operation === "session.attachment.read").map(row => row.sessionID)).toEqual(["ses_a", "ses_a"])
        }
      }
      await h.page.evaluate(`location.hash = '#screen/100'`)
      await h.wait(`document.querySelector('.suite-page [data-mcp-picker] [role=status]')?.getClientRects().length`)
      const exposed = await h.page.evaluate(`Array.from(document.querySelectorAll('[data-mcp-result]'), node => node.getAttribute('data-mcp-result'))`)
      if (phone) {
        await h.page.setMobileViewport(width, height)
        await h.wait(`document.querySelector('.phone[data-phone-screen="mcp"] [aria-busy="false"]')?.innerText.includes('No MCP servers on this machine.')`)
        for (const operation of ["integration.switches.get", "mcp.list", "mcp.resource.catalog"]) await h.waitRequest(operation)
        expect(await h.page.evaluate(`document.body.innerText.includes('MCP access not reported.')`)).toBe(false)
      }
      await h.page.navigate(`${h.relay.httpURL}/remote/session?session_id=ses_b&device_id=dev_1`)
      await h.wait(`document.querySelectorAll('.image-results').length === 2`)
      const states = await h.page.evaluate(`Array.from(document.querySelectorAll('.image-results'), row => row.textContent)`)
      expect(states).toEqual(["Original image saved", "Image quota or rate limit reached"])
      expect(await h.page.evaluate(`!!document.querySelector('.image-results :is(button, img), .composer__attachment') || /private-|ycoding-attachment|attachments\\/sha256/.test(document.body.innerText)`)).toBe(false)
      if (phone) {
        expect(await h.page.evaluate(`document.querySelectorAll('.phone-reply .image-results').length`)).toBe(2)
        await h.page.setCoarsePointer(false)
        await h.page.setViewport(950, 816)
        await h.wait(`!document.querySelector('.phone') && document.querySelectorAll('.transcript-message--assistant .image-results').length === 2`)
      }
      await h.wait(`document.querySelector('[aria-label="Open Team"]:not([inert])')`)
      await h.page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await h.wait(`document.querySelector('[aria-label="Expand Team"]') && document.querySelector('.team-view__task')`)
      await h.page.evaluate(`document.querySelector('[aria-label="Expand Team"]').click()`)
      await h.wait(`document.querySelector('.team-overview [data-action="inspect-child"]')`)
      await h.page.evaluate(`document.querySelector('.team-overview [data-action="inspect-child"]').click()`)
      const child = `document.querySelector('.team-overview .team-conversation')`
      await h.wait(`${child}?.querySelector('.team-conversation__message[data-kind="assistant"]')`)
      const inspection = await h.page.evaluate(`(() => {
        const node = ${child}
        return { privateFields: /private-|ycoding-attachment|attachments\\/sha256/.test(node.textContent),
          action: node.querySelector('button[aria-label="Open child Session to view ${image.name}"]')?.textContent,
          md: !!node.querySelector('img, [aria-label^="Attach"], [aria-label^="Download"]') }
      })()`, decodeRecord)
      expect({ exposed, inspection }).toEqual({ exposed: [], inspection: { privateFields: false, action: `${phone ? "Edited" : "Generated"} image: ${image.name}`, md: false } })
      expect(h.relay.requests.filter(row => row.operation.startsWith("mcp.app.") || row.operation === "session.interrupt")).toEqual([])
      expect(h.relay.requests.filter(row => row.operation === "session.attachment.read")).toHaveLength(2)
      expect(h.relay.requests.filter(row => row.operation === "session.prompt")).toHaveLength(1)
      expect(h.relay.requests.filter(row => ["session.attachment.upload", "session.switchModel"].includes(row.operation))).toEqual([])
      expect(h.relay.rejectedFrames).toEqual([])
    } finally {
      await h.close()
      await rm(downloads, { recursive: true })
    }
  }, 120_000)
}

for (const [width, height] of [[1440, 900], [768, 844]] as const) {
  test(`workspace search reports loading, empty, failure and retry at ${width}`, async () => {
    const h = await harness(width, height)
    try {
      await h.input("@empty")
      await h.wait(`document.body.textContent.includes('Searching project files…')`)
      await h.waitRequest("fs.find")
      expect(h.relay.requests.find((request) => request.operation === "fs.find")).toMatchObject({ sessionID: "ses_a", input: { query: "empty" } })
      h.release()
      await h.wait(`document.body.textContent.includes('No matching files in this workspace.')`)
      await h.input("@fail")
      await h.wait(`document.querySelector('[aria-label="Retry file search"]')`)
      expect(await h.page.evaluate(`document.querySelectorAll('.mini-composer__autocomplete [role=option]').length`)).toBe(0)
      await h.page.evaluate(`document.querySelector('[aria-label="Retry file search"]').click()`)
      await h.wait(`[...document.querySelectorAll('[role=option]')].some(item=>item.textContent.includes('src/fail.ts'))`)
    } finally { h.release(); await h.close() }
  }, 30000)

  test(`session drafts retain files and mentions across switches and clear after send at ${width}`, async () => {
    const h = await harness(width, height)
    try {
      await h.wait(`document.querySelector('.composer-resident:not([inert]) button[aria-label="Agent"]:not([disabled])')`)
      await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) button[aria-label="Agent"]').click()`)
      await h.wait(`[...document.querySelectorAll('[role=option]')].some(item=>item.textContent.includes('Builder'))`)
      await h.page.evaluate(`[...document.querySelectorAll('[role=option]')].find(item=>item.textContent.includes('Builder')).click()`)
      await h.input("@file")
      await h.wait(`[...document.querySelectorAll('[role=option]')].some(item=>item.textContent.includes('src/file.ts'))`)
      await h.page.evaluate(`[...document.querySelectorAll('[role=option]')].find(item=>item.textContent.includes('src/file.ts')).click()`)
      await h.page.evaluate(`(() => { const input=document.querySelector('.composer-resident:not([inert]) input[type=file]'); const dt=new DataTransfer(); dt.items.add(new File(['hello'],'test.txt',{type:'text/plain'})); input.files=dt.files; input.dispatchEvent(new Event('change',{bubbles:true})); })()`)
      await h.wait(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary')`)
      expect(await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary').textContent`)).toBe("1/64 files · 5 B / 40 MiB · 20 MiB per-file limit")
      await openSheet(h)
      await h.wait(`document.querySelector('.overlay--sessions-sheet .session-row[data-session-id="ses_b"]')`)
      await h.page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-row[data-session-id="ses_b"]').click()`)
      await h.wait(`document.querySelector('.composer-resident:not([inert]) .composer__input')?.value === ''`)
      expect(await h.page.evaluate(`!document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary')`)).toBe(true)
      await openSheet(h)
      await h.wait(`document.querySelector('.overlay--sessions-sheet .session-row[data-session-id="ses_a"]')`)
      await h.page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-row[data-session-id="ses_a"]').click()`)
      await h.wait(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary')`)
      expect(await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) button[aria-label="Agent"]').textContent`)).toContain("Builder")
      await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) [aria-label="Send prompt"]').click()`)
      await h.wait(`!document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary')`)
      await h.waitRequest("session.prompt")
      const prompt = h.relay.requests.find((request) => request.operation === "session.prompt")
      expect(h.relay.requests.find((request) => request.operation === "session.switchAgent")?.input?.agent).toBe("builder")
      expect(prompt?.input?.files).toEqual(expect.arrayContaining([expect.objectContaining({ uri: "file:///work/src/file.ts" }), expect.objectContaining({ name: "test.txt" })]))
      await h.wait(`document.querySelector('.composer-resident:not([inert]) button[aria-label="Agent"]').textContent.includes('God')`)
      await h.input("@src/file.ts ")
      await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) [aria-label="Send prompt"]').click()`)
      for (let i = 0; i < 200 && h.relay.requests.filter((request) => request.operation === "session.prompt").length < 2; i++) await Bun.sleep(30)
      const prompts = h.relay.requests.filter((request) => request.operation === "session.prompt")
      expect(prompts).toHaveLength(2)
      expect(prompts[1]?.input?.files).toBeUndefined()
    } finally { await h.close() }
  }, 30000)

  test(`verified membership and explicit motion off render at ${width}`, async () => {
    const h = await harness(width, height, true)
    try {
      await h.waitRequest("coordination.board")
      if (width < 1024) {
        await h.wait(`document.querySelector('.project-context-toggle')?.getBoundingClientRect().width > 0`)
        await h.page.evaluate(`document.querySelector('.project-context-toggle').click()`)
        await h.wait(`document.querySelector('.project-sheet:modal .project-context')?.innerText.includes('Master of Atlas')`)
        await h.page.pressEscape()
        await h.wait(`!document.querySelector('.project-sheet') && document.activeElement === document.querySelector('.project-context-toggle')`)
      } else await h.wait(`document.querySelector('#project-context-panel')?.textContent.includes('Master of Atlas')`)
      await openSheet(h)
      expect(await h.page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a[href]')].filter(item => item.getBoundingClientRect().width > 0).map(item => new URL(item.href).pathname)`, decodeArray(decodeString))).toEqual(expect.arrayContaining(["/remote/sessions", "/remote/usage", "/remote/settings"]))
      await h.page.evaluate(`document.querySelector('.overlay--sessions-sheet .overlay__close').click()`)
      await h.wait(`document.querySelector('.overlay--sessions-sheet') === null`)
      await h.wait(`document.querySelector('[aria-label="Open Team"]:not([inert])')?.getBoundingClientRect().width > 0`)
      await h.waitRequest("session.review.list")
      await h.waitRequest("coordination.board")
      expect(h.relay.requests.find((request) => request.operation === "coordination.board")?.input).toMatchObject({ groupID: summary.id })
      expect(await h.page.evaluate(`document.body.textContent.includes('Review items could not be loaded')`)).toBe(false)
      await goTo(h, "sessions")
      await h.wait(`location.pathname === '/remote/sessions'`)
      const newSession = ".sessions-page > .page-head .new-session__trigger"
      await h.wait(`document.querySelector(${JSON.stringify(newSession)})?.getBoundingClientRect().width > 0`)
      if (width < 1024) {
        const hit = await h.page.evaluate(`(() => { const button=document.querySelector(${JSON.stringify(newSession)}), rect=button.getBoundingClientRect(), x=rect.left+rect.width/2, y=rect.top+rect.height/2; return { x, y, reachable: rect.width > 0 && rect.height > 0 && !button.disabled && !button.closest('[inert], [aria-hidden="true"]') && x >= 0 && x < innerWidth && y >= 0 && y < innerHeight && button.contains(document.elementFromPoint(x,y)) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), reachable: (decodeBoolean)(record["reachable"]) } })
        expect(hit.reachable).toBe(true)
        await h.page.mouse("mousePressed", hit.x, hit.y)
        await h.page.mouse("mouseReleased", hit.x, hit.y)
      } else await h.page.evaluate(`document.querySelector(${JSON.stringify(newSession)}).click()`)
      await h.wait(`location.pathname === '/remote' && document.querySelector('.new-session-composer__repository button')?.getBoundingClientRect().width > 0`)
      await goTo(h, "sessions")
      await h.wait(`location.pathname === '/remote/sessions'`)
      await h.wait(`document.querySelector('.sessions-table__row[data-session-id="ses_a"]')?.textContent.includes('Master · Atlas')`)
      await h.wait(`document.querySelector('.sessions-table__row[data-session-id="ses_b"]')?.textContent.includes('Member · Atlas')`)
      expect(await h.page.evaluate(`[...document.querySelectorAll('.route-panel:not([inert]) .sessions-page .session-filters button')].filter(item => item.getBoundingClientRect().width > 0).map(item => item.textContent.trim())`)).toEqual(["All (2)", "Waiting (0)", "Running (0)", "Idle (2)", "Recent (2)", "Archived (0)", "Removed (0)"])
      await h.page.evaluate(`document.querySelector('.sessions-table__row[data-session-id="ses_a"] .sessions-table__select').click()`)
      await h.wait(`location.pathname === '/remote/session' && document.querySelector('.composer-resident:not([inert]) .composer__input')`)
      await h.wait(`document.querySelector('[aria-label="Open Team"]:not([inert])')?.getBoundingClientRect().width > 0`)
      const directory = process.env.YCODING_WEB_CAPTURE_DIR
      if (directory) {
        await mkdir(directory, { recursive: true })
        await Bun.write(join(directory, `accepted-ui-${width}-${crypto.randomUUID()}.png`), Buffer.from(await h.page.screenshot(), "base64"))
      }
      const modelPicker = h.composer
      await h.wait(`document.querySelector('${modelPicker} .model-control__trigger:not([disabled])')`)
      await h.page.evaluate(`document.querySelector('${modelPicker} .model-control__trigger').click(); document.documentElement.dataset.motion='off'`)
      await h.wait(`document.querySelector('button[aria-label="Model settings"]')`)
      await h.page.evaluate(`document.querySelector('button[aria-label="Model settings"]').click()`)
      await h.wait(`document.querySelector('.model-control__surface .model-control__sparkles i')`)
      const animations = await h.page.evaluate(`[...document.querySelectorAll('.model-control__surface .model-control__sparkles,.model-control__surface .model-control__sparkles i')].map(item=>getComputedStyle(item).animationName)`, decodeArray(decodeString))
      expect(animations.length).toBeGreaterThan(1)
      expect(animations.every((animation) => animation === "none")).toBe(true)
    } finally { await h.close() }
  }, 30000)

  test(`a transient relay reconnect preserves target attachments while connection replacement invalidates them at ${width}`, async () => {
    const h = await harness(width, height)
    try {
      await h.page.evaluate(`(() => { const input=document.querySelector('.composer-resident:not([inert]) input[type=file]'); const dt=new DataTransfer(); dt.items.add(new File(['hello'],'test.txt')); input.files=dt.files; input.dispatchEvent(new Event('change',{bubbles:true})); })()`)
      await h.wait(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary')`)
      h.relay.dropConnections(1012, "restart")
      for (let i = 0; i < 400 && h.relay.connections < 2; i++) await Bun.sleep(30)
      expect(h.relay.connections).toBeGreaterThanOrEqual(2)
      await h.wait(`document.querySelector('.composer-resident:not([inert]) .composer__input:not([disabled])')`)
      expect(await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary') !== null`)).toBe(true)
      h.relay.dropConnections(4403, "revoked")
      for (let i = 0; i < 400 && h.relay.connections < 3; i++) await Bun.sleep(30)
      expect(h.relay.connections).toBeGreaterThanOrEqual(3)
      await h.wait(`location.search.includes('ses_a') && document.querySelector('.composer-resident:not([inert]) .composer__input:not([disabled])')`)
      expect(await h.page.evaluate(`document.querySelector('.composer-resident:not([inert]) .composer__attachments-summary') === null`)).toBe(true)
    } finally { await h.close() }
  }, 30000)

  test(`team helper, context window, diff review, usage and settings render at ${width}`, async () => {
    const h = await harness(width, height, false, true)
    try {
      const context = ".composer__context-popover"
      await h.wait(`document.querySelector('.composer__context-trigger')`)
      await h.page.evaluate(`document.querySelector('.composer__context-trigger').focus()`)
      await h.wait(`document.querySelector('${context}')`)
      expect(await h.page.evaluate(`document.querySelector('${context}').textContent`)).toContain("19% used · 81% left")
      await h.page.pressEscape()
      await h.wait(`document.querySelector('.file-change-card__summary')?.textContent.includes('1 file changed')`)
      await h.page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
      await h.wait(`document.querySelector('.file-change-card__file-toggle')?.textContent.includes('app.ts')`)
      await h.page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
      expect(await h.page.evaluate(`(() => { const node = document.querySelector('.file-change-card__split'); return node && getComputedStyle(node).display !== 'none' && node.textContent.includes('const old = 1') && node.textContent.includes('const next = 2') ${width < 768 ? '' : "&& node.textContent.includes('Old') && node.textContent.includes('New')"}; })()`)).toBe(true)
      await h.wait(`document.querySelector('[aria-label="Open Team"]:not([inert])')`)
      await h.page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await h.wait(`document.querySelector('.team-view__usage .team-view__meter')`)
      expect(h.relay.requests.find((request) => request.operation === "session.subagent.list")?.sessionID).toBe("ses_a")
      expect(await h.page.evaluate(`[...document.querySelectorAll('.team-view [role=tab]')].map(item => item.textContent)`)).toEqual(["Subagents 1", "Review 0", "Shell 0", "Side chats 0"])
      expect(await h.page.evaluate(`[...document.querySelectorAll('.team-view__usage dt')].map(item => item.textContent)`)).toEqual(["Tokens (inclusive)", "Cost (inclusive)", "Context", "Step cache"])
      await h.page.evaluate(`document.querySelector('[aria-label="Close Session companion"]').click()`)
      await goTo(h, "usage")
      await h.wait(`location.pathname === '/remote/usage' && document.body.textContent.includes('Model incidents')`)
      for (const label of ["Today", "Yesterday", "Last 30 days", "Codex", "Model incidents"]) await h.wait(`document.querySelector('.usage-page')?.textContent.includes(${JSON.stringify(label)})`)
      await goTo(h, "settings")
      await h.wait(`location.pathname === '/remote/settings' && document.querySelector('.route-panel--active > .preferences') !== null`)
      const machine = `[...document.querySelectorAll('.route-panel--active .preferences__rail nav button')].find(item => item.textContent.trim() === 'Machine & pairing' && item.getClientRects().length > 0)`
      await h.wait(machine)
      await h.page.evaluate(`${machine}.click()`)
      for (const label of ["Machine", "Studio Mac", "Keep machine awake", "Appearance", "Notifications"]) await h.wait(`document.querySelector('.route-panel--active > .preferences')?.textContent.includes(${JSON.stringify(label)})`)
    } finally { await h.close() }
  }, 30000)
}

for (const [width, height, theme] of [[1363, 936, "dark"], [950, 816, "light"], [375, 812, "dark"], [390, 844, "light"]] as const) {
  test(`Cue & Recall: the built ${width}px reader displays v2 evidence and reopens the original v1 receipt`, async () => {
    const phone = width < 768
    const sessionID = "ses_a"
    const deviceID = "dev_1"
    const scores = { bm25: 0, semantic: 0.4, rrf: 0.01, rank: 2, exactRank: 4, bm25Rank: 9, semanticRank: 1,
      chunk: "ea".repeat(32), digest: "03".repeat(32), startByte: 0, endByte: 17, decision: "fused" }
    const revision = "sha256:" + "4a".repeat(32)
    const event = (version: 1 | 2) => ({
      type: "session.recall.recorded", id: `evt_recall_${version}`, created: 3 + version, sourceEpoch: "epoch_1",
      durable: { aggregateID: sessionID, seq: version, version },
      data: { sessionID, key: `receipt_${version}`, trigger: "prompt", outcome: "injected", elapsedMs: 1, injectedTokens: 4,
        methods: ["bm25", "semantic", "rrf"], items: [{ kind: "memory", id: `facts/source-${version}`, stage: "injected", method: "rrf",
          reason: "matched", source: { id: "memory:repository", revision }, scores: version === 1 ? { bm25: 0.5, rank: 0 } : scores },
          ...(!phone || version !== 1 ? [] : [{ kind: "memory", id: "withheld", stage: "rejected", method: "bm25", reason: "stale",
            source: { id: "memory:earlier", revision: "sha256:42" } }])] },
    })
    const rows = [event(1)]
    const relay = await startRelayDouble({
      mode: "tracks", advertisedSessions: [sessionID], watermark: 1,
      handler: request => {
        if (request.operation === "telemetry.consent.get") return { ok: true, value: { data: { noticeVersion: 1 } } }
        if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
        if (request.operation === "session.log.read") return { ok: true, value: { data: rows } }
        return "default"
      },
      fallback: async request => {
        const path = new URL(request.url).pathname
        const file = Bun.file(join(dist, path.startsWith("/remote") ? "index.html" : path))
        return request.method === "GET" && !path.startsWith("/api/") && await file.exists() ? new Response(file) : new Response(null, { status: 404 })
      },
    })
    const profile = await mkdtemp(join(tmpdir(), "ycoding-recall-"))
    const browser = await launchBrowser(executable, width, height, { profile }).catch(async (error: unknown) => {
      await relay.stop()
      throw error
    })
    try {
      const debugPort = (await readFile(join(profile, "DevToolsActivePort"), "utf8")).split("\n")[0]!
      const origin = new URL(relay.httpURL).origin
      const path = `${origin}/remote/session?session_id=${sessionID}&device_id=${deviceID}#screen/80`
      const summary = phone ? ".phone .pd-receipt" : ".session-tool-page__card summary"
      const content = phone ? ".phone__page" : ".session-tool-page__card[open]"
      const title = (index: number) => `Array.from(document.querySelectorAll('${summary}')).find(n => n.textContent.includes('facts/source-${index}'))`
      const text = `document.querySelector('${content}')?.innerText`
      const read = async (phase: "live" | "history") => {
        const initial = await blankTargets(debugPort)
        const page = await browser.openPage()
        const observer = await observePhone(page, { cwd: "/work", deviceID, debugPort, origin }, initial)
        const capture = async (step: string) => {
          const directory = process.env.YCODING_WEB_CAPTURE_DIR
          if (!directory) return
          await mkdir(directory, { recursive: true })
          await Bun.write(join(directory, `recall-${width}-${step}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
        }
        const choose = async (index: number) => {
          await until(page, `!!(${title(index)})`)
          await idle(page)
          if (phone) await tap(page, title(index))
          if (!phone) {
            await page.evaluate(`${title(index)}.focus()`)
            await page.pressKey("Enter", "Enter", 13, "\r")
          }
          await until(page, `${text}?.includes('memory:repository')`)
          await idle(page)
        }
        try {
          if (phone) await page.setMobileViewport(width, height)
          await page.setColorScheme(theme)
          await page.setReducedMotion(theme === "light")
          await page.injectOnNewDocument("localStorage.setItem('ycoding.theme', 'system')")
          await page.navigate(path)
          await until(page, `!!(${title(1)})`)
          expect(await page.evaluate("document.documentElement.dataset.theme")).toBe(theme)
          const live = event(2)
          if (phase === "live") {
            expect(await page.evaluate(`!!(${title(2)})`)).toBe(false)
            rows.push(live)
            relay.pushEvent(sessionID, live)
          }
          await until(page, `document.querySelectorAll('${summary}').length === 2 && !document.querySelector('details.session-tool-page__card[open]')`)
          await choose(phase === "live" ? 2 : 1)
          const details = await page.evaluate(text, decodeString)
          await capture(phase)
          expect(details.match(/memory:repository/g)).toHaveLength(1)
          expect(details.split(revision)).toHaveLength(2)
          expect(details).toContain(`memory:repository @ ${revision}`)
          if (phase === "live") {
            for (const field of ["bm25 0 · semantic 0.4 · rrf 0.01 · rank 3", "BM25 9 · semantic 1 · exact 4", "fused", scores.chunk, scores.digest, "[0, 17)"]) expect(details).toContain(field)
            if (phone) expect(details).toMatch(/1 delivered · 1 selected · 1 candidate\b/)
          }
          if (phase === "history") {
            expect(details).toContain("bm25 0.5 · rank 1")
            expect(details).not.toMatch(/UTF-8 bytes|source ranks|fused|digest/)
            if (phone) {
              expect(details).toContain("1 delivered · 1 selected · 2 candidates")
              expect(details.match(/memory:earlier/g)).toHaveLength(1)
              expect(details).toContain("memory:earlier @ sha256:42")
            }
          }
          if (!phone && phase === "live") {
            await page.evaluate(`document.querySelector('${content} dl').lastElementChild.scrollIntoView({block:'center',behavior:'instant'})`)
            await idle(page)
            await capture("passage")
          }
          const layout = `(() => {
            const root = document.querySelector('${content}')
            return [root, ...root.querySelectorAll('summary, p, dt, dd, strong')].filter(node => {
              if (!node.getClientRects().length) return false
              const rect = node.getBoundingClientRect()
              return rect.left < -1 || rect.right > innerWidth + 1 || node.scrollWidth > node.clientWidth + 1
            }).map(node => node.tagName)
          })()`
          expect(await page.evaluate(layout)).toEqual([])
          if (phone) {
            await tap(page, named("Back", ".phone__header"))
            await until(page, `document.querySelectorAll('${summary}').length === 2`)
            await idle(page)
          }
          expect(await page.evaluate("location.hash")).toBe("#screen/80")
          await observer.flush()
          expect(observer.trace.filter(row => row.event === "fact" && row.kind === live.type).map(row => [row.id, row.seq, row.track]))
            .toEqual(phase === "live" ? [[live.id, "2", `session/${sessionID}/live`]] : [])
          expect(observer.generation()).toBe(1)
          expect(observer.selected(sessionID)).toBe(true)
          expect(observer.duplicates()).toEqual([])
          expect(observer.trace.some(row => row.operation === "session.log.read" && row.event === "result" && row.outcome === "success")).toBe(true)
          if (phase === "live") {
            relay.dropConnections(1012, "restart")
            await settled(async () => observer.generation() === 2 && observer.selected(sessionID), () => "The selected Session did not reconnect")
            await until(page, `!!(${title(1)}) && !!(${title(2)})`)
            await idle(page)
            expect(await page.evaluate(`document.querySelectorAll('${summary}').length`)).toBe(2)
            expect(observer.duplicates()).toEqual([])
          }
        } finally {
          await observer.close().finally(() => page.close())
        }
      }
      await read("live")
      await settled(async () => relay.closeEvents.length === 2, () => "The two live connections were not both closed")
      await read("history")
      expect(relay.connections).toBe(3)
      expect(relay.rejectedFrames).toEqual([])
      expect(relay.requests.filter(request => /^(?:memory\.|session\.(?:prompt|interrupt|command)|telemetry\.(?:consent\.set|append))/.test(request.operation))).toEqual([])
    } finally {
      await browser.close().finally(relay.stop)
      await rm(profile, { recursive: true })
    }
  }, 180_000)
}
