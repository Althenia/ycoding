import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdir, writeFile } from "node:fs/promises"
import { Server } from "node:http"
import { isAbsolute, join } from "node:path"
import type { ViteDevServer } from "vite"
import { decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer")
const directory = process.env.YCODING_FOCUS_CAPTURE_DIR
if (directory && !isAbsolute(directory)) throw new Error("Specify an absolute private capture directory")
const viewport = { width: 1600, height: 1440 }
const tabs = ["Activity", "Review", "Running", "Changes", "Context"] as const
type Tab = typeof tabs[number]
const trigger = '.reader-switch [aria-controls="reader-changes"]'
const root = "#reader-changes"
const body = `${root} [role="tabpanel"]:not([hidden])`
const tab = (name: Tab) => `${root} [role="tab"][aria-label="${name}"]`
const fixture = "window.inspectorFixture"
const state = `${fixture}.state()`
const decisions = `${fixture}.calls.filter(call => call.operation === 'session.review.decide')`
let vite: ViteDevServer
let listener: Server
let browser: Awaited<ReturnType<typeof launchBrowser>>
let origin: string

beforeAll(async () => {
  if (directory) await mkdir(directory, { recursive: true, mode: 0o700 })
  const { createServer } = await import("vite")
  vite = await createServer({ root: join(import.meta.dir, ".."), server: { middlewareMode: true, hmr: false, ws: false } })
  listener = new Server(vite.middlewares)
  await new Promise<void>((resolve, reject) => { listener.once("error", reject); listener.listen(0, "127.0.0.1", resolve) })
  const address = listener.address()
  if (!address || typeof address === "string") throw new Error("Missing Vite listener")
  origin = `http://127.0.0.1:${address.port}`
  browser = await launchBrowser(chrome, viewport.width, viewport.height)
  const ready = Promise.withResolvers<never>()
  const timer = setTimeout(() => ready.reject(new Error("Chrome did not open a DevTools page before fixture navigation")), 10_000)
  const probe = await Promise.race([browser.openPage(), ready.promise]).finally(() => clearTimeout(timer))
  await probe.close()
}, 240_000)

afterAll(async () => {
  await browser?.close()
  await vite?.close()
  if (listener) await new Promise<void>((resolve, reject) => listener.close(error => error ? reject(error) : resolve()))
})

const get = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const selected = (name: Tab) => `${get(tab(name))}?.getAttribute('aria-selected') === 'true'`
const focused = (selector: string) => `document.activeElement === ${get(selector)}`
const visible = (selector: string) => `!!${get(selector)}?.getClientRects().length`
const until = async (page: Page, expression: string) => {
  const deadline = performance.now() + 60_000
  while (performance.now() < deadline) {
    if (await page.evaluate(`!!(${expression})`)) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out: ${expression}; ${await page.evaluate(`JSON.stringify({unexpected:${fixture}?.unexpected, panel:${get(root)}?.innerText, focus:document.activeElement?.getAttribute('aria-label')})`, decodeString)}`)
}
const settle = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`)
const enter = (page: Page) => page.pressKey("Enter", "Enter", 13, "\r")
const press = async (page: Page, selector: string, text?: string) => {
  const target = `[...document.querySelectorAll(${JSON.stringify(selector)})].filter(node => node.getClientRects().length && !node.matches(':disabled') && !node.closest('[inert]')${text ? ` && node.textContent.trim() === ${JSON.stringify(text)}` : ""})`
  await until(page, `${target}.length === 1`)
  await page.evaluate(`${target}[0].focus()`)
  expect(await page.evaluate(`document.activeElement === ${target}[0]`)).toBe(true)
  await enter(page)
}
const action = (page: Page, label: string) => press(page, `${body} button`, label)
const openMore = (page: Page) => press(page, `${body} .focus-changes__more > summary`)
const contains = (page: Page, text: string) => until(page, `${get(body)}?.innerText.toLowerCase().includes(${JSON.stringify(text.toLowerCase())})`)
const select = async (page: Page, name: Tab) => {
  if (!await page.evaluate(`!!${get(tab(name))}`)) {
    await press(page, `${root} button[aria-label="More inspector tabs"]`)
    const item = `[...document.querySelectorAll('${root} [role=menuitem]')].find(node => node.textContent.trim().startsWith(${JSON.stringify(name)}))`
    await until(page, `!!${item}`)
    await page.evaluate(`${item}.focus()`)
    await enter(page)
    await until(page, `${selected(name)} && ${focused(tab(name))}`)
  }
  await press(page, tab(name))
  await until(page, selected(name))
  expect(await page.evaluate(focused(tab(name)))).toBe(true)
}

function inspectorCase(width: number, name: string, scenario: string, mounted: boolean, verify: (page: Page, capture: (name: Tab, stage: string) => Promise<void>) => Promise<void>) {
  const surface = mounted ? "mounted" : "route"
  test(`Focus inspector ${width} ${surface}: ${name}`, async () => {
    const page = await browser.openPage()
    const capture = async (name: Tab, stage: string) => {
      await settle(page)
      const measured = await page.evaluate(`${get(root)}?.getBoundingClientRect().width`, decodeNumber)
      expect(measured).toBe(width)
      expect(await page.evaluate(`(() => {
        const host = ${get(root)}, panel = ${get(body)}, tab = ${get(tab(name))}
        const bounds = host.getBoundingClientRect()
        const rect = panel?.getBoundingClientRect()
        return host.querySelectorAll('[role=tab][aria-selected=true]').length === 1 && ${selected(name)} &&
          host.querySelectorAll('[role=tabpanel]:not([hidden])').length === 1 && panel.id === tab.getAttribute('aria-controls') &&
          panel.getAttribute('aria-labelledby') === tab.id && rect.height > 0 && rect.width > 0 && panel.innerText.trim().length > 0 &&
          bounds.left >= 0 && bounds.right <= innerWidth && rect.right <= bounds.right + 1 && rect.left >= bounds.left - 1 &&
          panel.scrollWidth <= panel.clientWidth + 1 && host.scrollWidth <= host.clientWidth + 1
      })()`)).toBe(true)
      if (!directory) return
      const file = `${surface}-${measured}-${name.toLowerCase()}-${stage}.png`
      const png = Buffer.from(await page.screenshot(), "base64")
      expect(png.subarray(0, 8).toString("hex")).toBe("89504e470d0a1a0a")
      expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([viewport.width, viewport.height])
      await writeFile(join(directory, file), png, { flag: "wx", mode: 0o600 })
      console.log(`${file}: ${measured}px inspector in ${viewport.width}×${viewport.height}`)
    }
    try {
      await page.setReducedMotion(true)
      await page.setColorScheme("dark")
      await page.navigate(`${origin}/verify/focus-inspector-fixture.html?width=${width}&scenario=${scenario}${mounted ? "&mounted" : ""}`)
      if (scenario === "opening") await until(page, `${fixture} && ${state}.live?.status === 'loading'`)
      if (scenario !== "opening") await until(page, `${fixture} && ${state}.live?.verified && ${state}.view?.messages.length >= 6`)
      if (scenario !== "loading" && scenario !== "opening") await until(page, `${state}.view?.review && ['ready','error'].includes(${state}.team?.status) && (${state}.team.status === 'error' || ${state}.team.shellStatus !== 'loading')`)
      if (mounted) {
        await until(page, `!!window.openInspectorGraph`)
        await page.evaluate(`window.openInspectorGraph()`)
      }
      if (!mounted) {
        await until(page, visible('.conversation-pane[data-session-view="focus"] .transcript-message'))
        expect(await page.evaluate(`!!${get(root)}`)).toBe(false)
        await press(page, trigger)
      }
      await until(page, selected("Changes"))
      await verify(page, capture)
      expect(await page.evaluate(`${fixture}.unexpected`)).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

const stream = async (page: Page, name: Tab, target: string) => {
  await page.evaluate(`window.inspectorFocus = document.activeElement; ${fixture}.start()`)
  await until(page, `${state}.view.messages.some(message => message.id === 'msg_live' && message.parts.some(part => part.text === 'Proofreading the final captions'))`)
  await settle(page)
  expect(await page.evaluate(`${selected(name)} && ${focused(target)} && document.activeElement === window.inspectorFocus`)).toBe(true)
}
const reconnect = async (page: Page, name: Tab, target: string, capture: (name: Tab, stage: string) => Promise<void>) => {
  const geometry = () => page.evaluate(`(() => {
    const panel = ${get(body)}, rect = panel.getBoundingClientRect()
    return [rect.top, rect.height, panel.querySelector('h3').getBoundingClientRect().top, ${get(target)}.getBoundingClientRect().top]
  })()`)
  const before = await geometry()
  const reads = await page.evaluate(`${fixture}.calls.filter(call => call.operation === 'session.snapshot').length`, decodeNumber)
  await page.evaluate(`${fixture}.disconnect()`)
  await until(page, `${get(root)}?.innerText.includes('Reconnecting') && ${state}.live?.status === 'recovering'`)
  expect(await page.evaluate(`${selected(name)} && ${focused(target)}`)).toBe(true)
  await capture(name, "reconnecting")
  expect(await geometry()).toEqual(before)
  await page.evaluate(`${fixture}.reconnect()`)
  await until(page, `${fixture}.calls.filter(call => call.operation === 'session.snapshot').length > ${reads} && ${state}.live?.verified && ${state}.live.status === 'live' && ${state}.connection.kind === 'connected'`)
  await settle(page)
  expect(await page.evaluate(`${selected(name)} && ${focused(target)} && !${get(root)}.innerText.includes('Reconnecting')`)).toBe(true)
  await capture(name, "reconnected")
  expect(await geometry()).toEqual(before)
}

test("Focus preserves a paused first row on every reconnect frame", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1600, 1360)
    await page.setReducedMotion(true)
    await page.setCoarsePointer(true)
    await page.navigate(`${origin}/verify/focus-inspector-fixture.html?width=320&scenario=ready`)
    const port = get(".workspace__scroll")
    await until(page, `${state}.live?.verified && ${state}.view?.review && ${state}.team?.status === 'ready' && ${port}.scrollTop > 80`)
    await settle(page)
    await page.wheel(540, 340, 0, -96)
    await until(page, visible('button[aria-label="Jump to latest"]'))
    await settle(page)
    await page.evaluate(`(() => {
      const port = ${port}, row = port.querySelector('[data-message-id="msg_prompt_0"]')
      window.offsets = []
      const sample = () => {
        window.offsets.push(row.isConnected ? row.getBoundingClientRect().top - port.getBoundingClientRect().top : null)
        window.sampling = requestAnimationFrame(sample)
      }
      sample()
    })()`)
    await page.evaluate(`${fixture}.start()`)
    await until(page, `document.querySelector('.conversation-pane')?.innerText.includes('Proofreading the final captions')`)
    await page.evaluate(`${fixture}.disconnect()`)
    await until(page, `${state}.live.status === 'recovering'`)
    await settle(page)
    await page.evaluate(`${fixture}.reconnect()`)
    await until(page, `${state}.live.verified && ${state}.live.status === 'live' && ${state}.connection.kind === 'connected'`)
    await settle(page)
    const offsets = await page.evaluate(`(cancelAnimationFrame(window.sampling), [...new Set(window.offsets)])`)
    expect(offsets).toEqual([expect.any(Number)])
    expect(await page.evaluate(visible('button[aria-label="Jump to latest"]'))).toBe(true)
    expect(await page.evaluate(`${fixture}.unexpected`)).toEqual([])
  } finally { await page.close() }
}, 240_000)

for (const width of [320, 440]) {
  inspectorCase(width, "default, tab geometry, keyboard selection and close return", "ready", false, async (page, capture) => {
    await contains(page, "compare revisions")
    const paths = `[...document.querySelectorAll('${body} .file-change-card__file-toggle .file-change-card__path')].filter(node => node.getClientRects().length).map(node => node.dataset.tooltip)`
    await until(page, `${paths}.length === 3`)
    expect(await page.evaluate(paths)).toEqual(["credits.md", "index.md", "illustrated-guide/cover-and-inside-panel-captions-for-every-translated-edition.md"])
    await settle(page)
    const shownTabs = `[...document.querySelectorAll('#reader-changes [role=tab]')].map(button => button.getAttribute('aria-label'))`
    const more = `${root} button[aria-label="More inspector tabs"]`
    if (width === 320) {
      expect(await page.evaluate(`!!${get(more)}`)).toBe(true)
      await press(page, more)
      expect(await page.evaluate(`${get(more)}.getAttribute('aria-expanded')`)).toBe("true")
      const overflow = await page.evaluate(`JSON.stringify([...document.querySelectorAll('${root} [role=menuitem]')].map(item => item.textContent.trim().replace(/ \\d+$/, '')))`, decodeString)
      const visibleTabs = await page.evaluate(`JSON.stringify(${shownTabs})`, decodeString)
      expect([...JSON.parse(visibleTabs), ...JSON.parse(overflow)].sort()).toEqual([...tabs].sort())
      expect(JSON.parse(visibleTabs)).toContain("Changes")
      await page.pressEscape()
      expect(await page.evaluate(`!document.querySelector('${root} [role=menu]') && ${focused(more)}`)).toBe(true)
    }
    if (width !== 320) {
      expect(await page.evaluate(shownTabs)).toEqual(tabs)
      expect(await page.evaluate(`!!${get(more)}`)).toBe(false)
    }
    if (await page.evaluate(`!!${get(tab("Review"))}`)) expect(await page.evaluate(`${get(tab("Review"))}.innerText`)).toMatch(/Review\s*2/i)
    expect(await page.evaluate(`(() => {
      const buttons = [...document.querySelectorAll('#reader-changes [role=tab]')]
      const rects = buttons.map(button => button.getBoundingClientRect())
      return buttons.every(button => button.scrollWidth <= button.clientWidth + 1 && button.tabIndex === (button.getAttribute('aria-selected') === 'true' ? 0 : -1)) &&
        rects.every(box => Math.round(box.height) === ${width === 320 ? 32 : 40} && Math.round(box.top - rects[0].top) === 0 &&
          box.left >= ${get(root)}.getBoundingClientRect().left && box.right <= ${get(root)}.getBoundingClientRect().right)
    })()`)).toBe(true)
    await capture("Changes", "default")
    await select(page, "Changes")
    for (const [key, code, name] of [["ArrowRight", 39, "Context"], ["ArrowRight", 39, "Activity"], ["ArrowLeft", 37, "Context"], ["Home", 36, "Activity"], ["ArrowRight", 39, "Review"], ["ArrowRight", 39, "Running"], ["End", 35, "Context"]] as const) {
      await page.pressKey(key, key, code)
      expect(await page.evaluate(`${selected(name)} && ${focused(tab(name))}`)).toBe(true)
    }
    await page.pressKey("Tab", "Tab", 9, undefined, 8)
    expect(await page.evaluate(focused('#reader-changes .reader-panel__collapse[aria-label="Close Changes"]'))).toBe(true)
    await page.pressKey("Tab", "Tab", 9)
    expect(await page.evaluate(focused(tab("Context")))).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`!${get(root)} && ${focused(trigger)}`)).toBe(true)
    await press(page, trigger)
    await press(page, '#reader-changes .reader-panel__collapse[aria-label="Close Changes"]')
    expect(await page.evaluate(`!${get(root)} && ${focused(trigger)}`)).toBe(true)
  })
  inspectorCase(width, "selection survives a live delta and verified reconnect", "ready", false, async (page, capture) => {
    await select(page, "Running")
    await contains(page, "Check contrast")
    await stream(page, "Running", tab("Running"))
    await until(page, `document.querySelector('.conversation-pane')?.innerText.includes('Proofreading the final captions')`)
    await reconnect(page, "Running", tab("Running"), capture)
  })
}

for (const width of [320, 440]) {
  inspectorCase(width, "history, pagination, live work, waiting child and shell output", "ready", true, async (page, capture) => {
    await select(page, "Activity")
    await contains(page, "Export cover proof")
    await contains(page, "5 reported")
    await capture("Activity", "populated")
    await press(page, `${body} [data-session-id="ses_spacing"] button[aria-expanded]`)
    await contains(page, "Open child session")
    await press(page, `${body} [data-shell-id="sh_proof"] button[aria-expanded]`)
    await contains(page, "Missing cover artwork")
    await capture("Activity", "expanded")
    await action(page, "Close shell output")
    expect(await page.evaluate(focused(`${body} [data-shell-id="sh_proof"] button[aria-expanded]`))).toBe(true)
    await action(page, "Load more subagents")
    await contains(page, "Validate earlier illustrations")
    await select(page, "Running")
    await contains(page, "Proof captions")
    await contains(page, "Waiting")
    expect(await page.evaluate(`${get(body)}.querySelectorAll('[data-session-id]').length`)).toBe(2)
    expect(await page.evaluate(`${get(body)}.innerText`)).not.toMatch(/Export cover proof|Build print preview|Validate earlier illustrations/)
    await capture("Running", "populated")
    const waiting = `${body} [data-session-id="ses_contrast"] button[aria-expanded]`
    await press(page, waiting)
    await contains(page, "Which caption should lead?")
    await contains(page, "Open child session")
    await capture("Running", "waiting-expanded")
    await stream(page, "Running", waiting)
    await reconnect(page, "Running", waiting, capture)
    expect(await page.evaluate(`${get(waiting)}.getAttribute('aria-expanded')`)).toBe("true")
    await action(page, "Open output")
    await until(page, selected("Activity"))
    await contains(page, "Checking captions")
    expect(await page.evaluate(`${fixture}.calls.filter(call => call.operation === 'shell.output').map(call => [call.id, call.input])`)).toEqual(["sh_proof", "sh_live"].map(id => ["ses_guide", { id, cursor: 0, limit: 65536 }]))
    await capture("Activity", "live-output")
  })

  for (const result of ["ok", "failed", "unknown"]) {
    inspectorCase(width, `review ${result}: one scoped editor, only supplied actions, no replay`, "ready", true, async (page, capture) => {
      const permission = `${body} [data-review-row="rvw_cover"]`
      const question = `${body} [data-review-row="rvw_caption"]`
      await select(page, "Review")
      await contains(page, "Which caption should lead?")
      if (result === "ok") {
        await capture("Review", "waiting")
        await press(page, question)
        await until(page, visible(`${body} [data-review-item="rvw_caption"]`))
        await capture("Review", "question")
      }
      await press(page, permission)
      await contains(page, "Allow once")
      expect(await page.evaluate(`${get(body)}.querySelectorAll('[data-review-row][aria-expanded=true]').length`)).toBe(1)
      expect(await page.evaluate(`${get(`${body} [data-review-item="rvw_cover"]`)}.innerText`)).not.toMatch(/Allow for this Session|Dismiss review/)
      expect(await page.evaluate(decisions)).toEqual([])
      expect(await page.evaluate(`(() => {
        const panel = ${get(body)}.getBoundingClientRect()
        const actions = ${get(`${body} [data-review-item="rvw_cover"]`)}.querySelectorAll('[data-decision-key]')
        return actions.length === 2 && [...actions].every(button => {
          const rect = button.getBoundingClientRect()
          return rect.width > 0 && rect.left >= panel.left && rect.right <= panel.right && button.scrollWidth <= button.clientWidth + 1
        })
      })()`)).toBe(true)
      if (result === "ok") await capture("Review", "expanded")
      await action(page, "Deny")
      await contains(page, "Sending decision")
      if (result === "ok") await capture("Review", "sending")
      expect(await page.evaluate(`${get(`${body} [data-review-item="rvw_cover"] [data-decision-key="n"]`)}.matches(':disabled')`)).toBe(true)
      await page.evaluate(`${fixture}.settle('${result}')`)
      if (result === "ok") await until(page, `!${get(permission)} && ${focused(question)}`)
      if (result === "failed") await contains(page, "Not sent")
      if (result === "unknown") {
        await contains(page, "Unconfirmed")
        expect(await page.evaluate(`${get(`${body} [data-review-item="rvw_cover"] [data-decision-key="n"]`)}.matches(':disabled')`)).toBe(true)
      }
      await capture("Review", result)
      expect(await page.evaluate(decisions)).toEqual([{ operation: "session.review.decide", id: "ses_guide", input: { itemID: "rvw_cover", decision: { kind: "permission", reply: "reject" } } }])
    })
  }

  inspectorCase(width, "last execution ends while a child still waits", "ready", true, async (page, capture) => {
    await select(page, "Running")
    await page.evaluate(`${fixture}.finish()`)
    await until(page, `!${get(tab("Running"))} && ${selected("Activity")} && ${focused(tab("Activity"))}`)
    await contains(page, "Waiting")
    expect(await page.evaluate(`${state}.team.tasks.find(item => item.sessionID === 'ses_proof').state`)).toBe("completed")
    expect(await page.evaluate(`${state}.team.shells.find(item => item.id === 'sh_live').status`)).toBe("exited")
    await capture("Activity", "execution-ended")
  })

  inspectorCase(width, "turn selection, diff mode, full changes and return focus", "ready", true, async (page, capture) => {
    const toggle = `${body} .file-change-card__file-toggle`
    const scope = `${body} button[aria-label="Scope"]`
    const mode = `${body} button[aria-label="View"]`
    await until(page, `document.querySelectorAll('${toggle}').length === 3`)
    await capture("Changes", "populated")
    await openMore(page)
    await press(page, scope)
    await until(page, `document.querySelector('[role=listbox][aria-label=Scope]')?.innerText.includes('Turn 3')`)
    expect(await page.evaluate(`document.querySelector('[role=listbox][aria-label=Scope]').innerText`)).not.toMatch(/msg_|ses_/)
    await capture("Changes", "scopes")
    await page.pressKey("ArrowDown", "ArrowDown", 40)
    await enter(page)
    await until(page, `document.querySelectorAll('${toggle}').length === 1 && ${get(scope)}.innerText.includes('Turn 3')`)
    await contains(page, "Winter garden at dawn")
    await capture("Changes", "expanded")
    await press(page, toggle)
    expect(await page.evaluate(`${get(toggle)}.getAttribute('aria-expanded')`)).toBe("false")
    await press(page, toggle)
    await until(page, visible(`${body} .file-change-card__unified .file-change-card__line`))
    await press(page, mode)
    await page.pressKey("End", "End", 35)
    await enter(page)
    await until(page, `${get(mode)}.innerText.includes('Unified')`)
    await action(page, "Refresh")
    await until(page, `${fixture}.calls.filter(call => call.operation === 'session.capturedChanges.list').length >= 4`)
    expect(await page.evaluate(`${fixture}.calls.filter(call => call.operation === 'session.capturedChanges.list').slice(-2).map(call => call.input ?? null)`)).toEqual([null, { cursor: "last" }])
    await action(page, "Open full changes page")
    await until(page, visible(".focus-full"))
    await press(page, ".focus-full button", "Wrap diff lines")
    await press(page, ".focus-full button", "Show selected file only")
    expect(await page.evaluate(`document.querySelectorAll('.focus-full__controls [aria-pressed=true]').length`)).toBe(3)
    await capture("Changes", "full")
    await page.pressEscape()
    await until(page, `!${get(".focus-full")} && document.activeElement?.textContent === 'Open full changes page'`)
    await contains(page, "Winter garden at dawn")
    expect(await page.evaluate(`${get(scope)}.innerText`)).toContain("Turn 3")
    expect(await page.evaluate(`${get(mode)}.innerText`)).toContain("Unified")
  })

  inspectorCase(width, "measured window, estimate, recorded cost, cache and tasks are open without a click", "ready", true, async (page, capture) => {
    await select(page, "Context")
    await contains(page, "32,000 of 80,000 tokens")
    await contains(page, "$1.20 recorded")
    await contains(page, "1 of 3 done")
    expect(await page.evaluate(`${get(`${body} .focus-context a`)}.getBoundingClientRect().height`, decodeNumber)).toBeGreaterThanOrEqual(24)
    expect(await page.evaluate(`${get(`${body} [role=progressbar]`)}.getAttribute('aria-valuenow')`)).toBe("40")
    await contains(page, "30,000 estimated input tokens")
    await contains(page, "Context history")
    await contains(page, "Cache read")
    expect(await page.evaluate(`${get(body)}.querySelectorAll('.focus-context__legend tbody tr').length`)).toBe(7)
    expect(await page.evaluate(visible(`${body} .focus-ring`))).toBe(true)
    await capture("Context", "populated")
    await action(page, "Session policy")
    await contains(page, "Permissions")
    await capture("Context", "policy")
  })

  inspectorCase(width, "loading before admission then independently held detail reads", "opening", true, async (page, capture) => {
    await contains(page, "Reading captured changes")
    await capture("Changes", "loading")
    await select(page, "Context")
    await contains(page, "Reading the latest context measurement")
    await capture("Context", "loading")
    await page.evaluate(`${fixture}.release()`)
    await contains(page, "32,000 of 80,000 tokens")
  })

  for (const scenario of ["loading", "empty", "error"] as const) {
    inspectorCase(width, `detail reads: ${scenario}`, scenario, true, async (page, capture) => {
      const text = {
        loading: ["Reading activity", "Reading reviews", "Reading running work"],
        empty: ["No finished subagents", "Nothing waiting on you", "No running shells"],
        error: ["Failed to read subagents", "Review items could not be loaded", "Failed to read subagents"],
      }[scenario]
      for (const [index, name] of (["Activity", "Review", "Running"] as const).entries()) {
        await select(page, name)
        await contains(page, text[index]!)
        await capture(name, scenario)
      }
      if (scenario === "loading") {
        await page.evaluate(`${fixture}.release()`)
        await contains(page, "Proof captions")
        return
      }
      await select(page, "Context")
      await contains(page, scenario === "empty" ? "No session tasks" : "The latest Session usage read failed")
      await capture("Context", scenario)
      await select(page, "Changes")
      if (scenario === "error") {
        await openMore(page)
        await action(page, "Refresh")
      }
      await contains(page, scenario === "empty" ? "No captured changes reported" : "Connection lost")
      await capture("Changes", scenario)
      if (scenario === "error") {
        await page.evaluate(`${fixture}.release()`)
        await action(page, "Refresh")
        await contains(page, "credits.md")
        await select(page, "Review")
        await action(page, "Retry")
        await contains(page, "Which caption should lead?")
      }
    })
  }

  for (const scenario of ["stale", "unavailable"] as const) {
    inspectorCase(width, `${scenario} context never shows a current estimate`, scenario, true, async (page, capture) => {
      if (scenario === "unavailable") {
        await contains(page, "Diff unavailable")
        await capture("Changes", scenario)
        for (const name of ["Activity", "Running"] as const) {
          await select(page, name)
          await contains(page, "Shells unavailable")
          await capture(name, scenario)
        }
      }
      await select(page, "Context")
      await contains(page, scenario === "stale" ? "The model changed after the last measurement" : "No context measurements yet")
      expect(await page.evaluate(`!!${get(`${body} :is(.focus-ring,[role=progressbar])`)}`)).toBe(false)
      if (scenario === "unavailable") {
        await contains(page, "This response did not include cache counts")
        expect(await page.evaluate(`${get(body)}.innerText`)).not.toMatch(/Cache read|0 tokens used/)
      }
      await capture("Context", scenario)
    })
  }
}
