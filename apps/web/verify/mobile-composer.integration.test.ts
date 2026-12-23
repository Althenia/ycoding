import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { join } from "node:path"
import { tmpdir } from "node:os"
import { launchBrowser, decodeArray, decodeBoolean, decodeLiteral, decodeNullable, decodeNumber, decodeRecord, decodeString, decodeUnion } from "./cdp"

const port = 4829
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let captures: string

type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>
const composer = ".mini-composer__mount"
const viewports = [[320, 700], [390, 844], [820, 1180], [1440, 900]] as const

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 80 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
  captures = await mkdtemp(join(tmpdir(), "ycoding-mobile-composer-"))
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited; if (captures) await rm(captures, { recursive: true }) })

test("a running Session uses one stable composer slot for Send and Stop", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await openComposer(page, "light")
    const action = `document.querySelector('${composer} :is(.mini-composer__send, .mini-composer__interrupt)')`
    const count = `document.querySelectorAll('${composer} :is(.mini-composer__send, .mini-composer__interrupt)').length`
    await page.evaluate(`window.composerPrimaryAction = ${action}; [...document.querySelectorAll('button')].find(button => button.textContent === 'Toggle running').click()`)
    await wait(page, `document.querySelector('${composer} .mini-composer__interrupt') !== null`)
    expect(await page.evaluate(count)).toBe(1)
    expect(await page.evaluate(`${action} === window.composerPrimaryAction`)).toBe(true)
    expect(await page.evaluate(`${action}.getAttribute('aria-label')`)).toBe("Interrupt the running step")
    await page.evaluate(`document.querySelector('${composer} textarea').focus()`)
    await page.pressKey("x", "KeyX", 88, "x")
    await wait(page, `${action}.getAttribute('aria-label') === 'Send prompt' && !${action}.disabled`)
    expect(await page.evaluate(count)).toBe(1)
    expect(await page.evaluate(`${action} === window.composerPrimaryAction && document.activeElement.matches('${composer} textarea')`)).toBe(true)
    await page.pressKey("Backspace", "Backspace", 8)
    await wait(page, `${action}.getAttribute('aria-label') === 'Interrupt the running step'`)
    expect(await page.evaluate(count)).toBe(1)
  } finally { await page.close() }
}, 60_000)

for (const [width, height] of viewports) for (const theme of ["light", "dark"]) {
  test(`the conversation composer and companion keep controls and policy visible at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      if (width < 768) await page.setCoarsePointer(true)
      await openComposer(page, theme)
      await page.evaluate(`window.composerSetGoalStatus('active')`)
      await wait(page, `document.querySelector('#session-companion-panel .session-status__active-goal') !== null`)
      await page.evaluate(`[...document.querySelectorAll('button')].find(button => button.textContent === 'Toggle running').click()`)
      await wait(page, `document.querySelector('${composer} .mini-composer__interrupt') !== null`)
      const layout = await page.evaluate(`(() => {
        const mount = document.querySelector('${composer}'), row = mount.querySelector('.composer__row').getBoundingClientRect()
        const named = { attach: '.composer-shortcut[aria-label="Add to conversation"]', delivery: '.composer__delivery-toggle', interrupt: '.mini-composer__interrupt', autonomy: '.session-status__autonomous-trigger', goal: '.session-status__goal-trigger' }
        const boxes = Object.entries(named).map(([name, selector]) => [name, mount.querySelector(selector).getBoundingClientRect()])
        const auto = mount.querySelector('.session-status__autonomous-trigger')
        return {
          overflow: document.documentElement.scrollWidth > innerWidth,
          escaped: [...mount.querySelectorAll('.composer__row button, .composer__row textarea, .session-status__mode')].filter(item => item.getClientRects().length > 0).filter(item => { const rect = item.getBoundingClientRect(); return rect.left < row.left - 1 || rect.right > row.right + 1 || rect.left < 0 || rect.right > innerWidth }).map(item => item.getAttribute('aria-label') ?? item.className),
          undersized: ${width < 768 ? "boxes.filter(([, rect]) => rect.width < 44 || rect.height < 44).map(([name]) => name)" : "[]"},
          words: document.querySelector('#session-companion-panel .session-status__active-goal').textContent.trim(),
          trigger: auto.querySelector('.session-status__autonomous-label').textContent.trim(),
          name: auto.getAttribute('aria-label'),
          title: auto.getAttribute('data-tooltip'),
          chips: [...document.querySelectorAll('#session-companion-panel .session-status__mode')].filter(item => item.getClientRects().length > 0).map(item => item.innerText.trim()),
          codes: /(^|\\s)(Au·|P·|G·|Q·|Zz|R\\d)/.test(mount.innerText),
          summaryHeight: mount.querySelector('.composer__row').getBoundingClientRect().height,
          names: Object.values(named).map(selector => mount.querySelector(selector).getAttribute('aria-label')),
          draftHeight: mount.querySelector('textarea').getBoundingClientRect().height,
          draftLabel: mount.querySelector('textarea').getAttribute('aria-label'),
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), escaped: (decodeArray(decodeString))(record["escaped"]), undersized: (decodeArray(decodeString))(record["undersized"]), words: (decodeString)(record["words"]), trigger: (decodeString)(record["trigger"]), name: (decodeNullable(decodeString))(record["name"]), title: (decodeNullable(decodeString))(record["title"]), chips: (decodeArray(decodeString))(record["chips"]), codes: (decodeBoolean)(record["codes"]), summaryHeight: (decodeNumber)(record["summaryHeight"]), names: (decodeArray(decodeString))(record["names"]), draftHeight: (decodeNumber)(record["draftHeight"]), draftLabel: (decodeNullable(decodeString))(record["draftLabel"]) } })
      expect(layout.overflow).toBe(false)
      expect(layout.escaped).toEqual([])
      expect(layout.undersized).toEqual([])
      expect(layout.words).toBe("Goal active · Finish task")
      expect(layout.name).toBe("Approval: Mixed · Permissions Auto, Guardrails Auto, Answers Manual")
      expect(layout.title).toBe(`${layout.name} · Switch to Always Ask`)
      expect(layout.chips).toEqual([])
      expect(layout.codes).toBe(false)
      expect(layout.trigger).toBe("Mixed")
      expect(layout.names).toEqual(["Add to conversation", "Steer mode; switch to Queue", "Interrupt the running step", "Approval: Mixed · Permissions Auto, Guardrails Auto, Answers Manual", "Goal active"])
      expect(layout.draftLabel).toBe("Message your agent")
      expect(layout.draftHeight).toBeGreaterThanOrEqual(44)
      if (width < 768) expect(layout.summaryHeight).toBeLessThanOrEqual(320)
      await capture(page, `mobile-composer-${width}-${theme}`)
    } finally { await page.close() }
  }, 120_000)
}

for (const [width, height] of [[768, 1024], [820, 1180], [1024, 768], [1440, 900]] as const) for (const theme of ["light", "dark"]) {
  test(`wide composer controls and companion details remain readable at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      await openComposer(page, theme)
      const idle = await page.evaluate(`document.querySelector('${composer} .composer__row').getBoundingClientRect().height`, decodeNumber)
      await page.evaluate(`window.composerSetGoalStatus('active')`)
      await wait(page, `document.querySelector('#session-companion-panel .session-status__active-goal') !== null`)
      await settle(page)
      const geometry = await page.evaluate(`(() => {
        const mount = document.querySelector('${composer}'), row = mount.querySelector('.composer__row'), box = row.getBoundingClientRect()
        const rect = selector => mount.querySelector(selector).getBoundingClientRect()
        const controls = ['.composer__controls button[aria-label="Agent"]', '.composer__controls button[aria-label="Model"]', '.session-status__autonomous-trigger', '.session-status__goal-trigger'].map(rect)
        const panel = document.querySelector('#session-companion-panel'), goal = panel.querySelector('.session-status__active-goal')
        return {
          row: box.height,
          sameLine: controls[0].top < controls[1].bottom && controls[1].top < controls[0].bottom && controls[2].top < controls[3].bottom && controls[3].top < controls[2].bottom,
          detailsOutsideComposer: !mount.querySelector('.session-status__mode,.session-status__active-goal'),
          goalText: goal.scrollWidth <= goal.clientWidth + 1,
          words: [...panel.querySelectorAll('.session-status__mode')].map(item => item.innerText.trim()),
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, row: (decodeNumber)(record["row"]), sameLine: (decodeBoolean)(record["sameLine"]), detailsOutsideComposer: (decodeBoolean)(record["detailsOutsideComposer"]), goalText: (decodeBoolean)(record["goalText"]), words: (decodeArray(decodeString))(record["words"]) } })
      expect(geometry.sameLine).toBe(true)
      expect(geometry.detailsOutsideComposer).toBe(true)
      expect(geometry.words).toEqual([])
      expect(geometry.goalText).toBe(true)
      expect(geometry.row).toBeLessThanOrEqual(idle + 1)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await capture(page, `mobile-composer-wide-${width}-${theme}`)
    } finally { await page.close() }
  }, 120_000)
}

for (const [width, height] of [[320, 700], [390, 844], [820, 1180]] as const) for (const theme of ["light", "dark"]) {
  test(`the selected Conversation keeps its composer and companion usable at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      if (width < 768) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      await wait(page, `document.querySelector('.workspace__main .composer__row') !== null && document.querySelector('.workspace__main .session-status__goal-trigger') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
      await settle(page)
      const shell = await page.evaluate(`(() => {
        const composer = document.querySelector('.workspace__main .composer').getBoundingClientRect(), draft = document.querySelector('.workspace__main textarea').getBoundingClientRect(), transcript = document.querySelector('.workspace__scroll').getBoundingClientRect()
        const small = [...document.querySelectorAll('.workspace__main .composer button')].filter(item => item.getClientRects().length > 0).filter(item => ${width < 768 ? "item.getBoundingClientRect().height < 44" : "false"}).map(item => item.outerHTML.slice(0,300))
        const main = document.querySelector('.workspace__main'), label = main.querySelector('.composer__mobile-label'), slot = document.querySelector('.workspace__scroll .transcript-activity'), preview = main.querySelector('.session-status__active-goal')
        const prefixVisible = () => { if (!label) return null; const agent = label.querySelector('strong'), bolt = label.querySelector('.status-footer__bolt'), model = bolt?.nextSibling; if (!agent?.firstChild || !bolt || !model || model.nodeType !== Node.TEXT_NODE || !agent.textContent?.trim() || bolt.textContent !== 'ϟ' || !model.textContent?.trim()) return false; const range = document.createRange(), box = label.getBoundingClientRect(); range.setStart(agent.firstChild, 0); range.setEnd(model, 1); const rect = range.getBoundingClientRect(); return rect.left >= box.left - 0.5 && rect.right <= box.right + 0.5 && agent.getBoundingClientRect().right <= box.right + 0.5 && bolt.getBoundingClientRect().right <= box.right + 0.5 }
        const identity = main.querySelector('.composer__mobile-trigger'), peer = main.querySelector('.composer-toolbar__more:not([hidden])') ?? main.querySelector('.session-status__autonomous-trigger')
        return { overflow: document.documentElement.scrollWidth > innerWidth, composerInside: composer.left >= 0 && composer.right <= innerWidth && composer.bottom <= innerHeight + 1, draft: draft.height, transcript: transcript.height, targets: small, identityVisible: prefixVisible(), identityLine: identity && peer ? Math.abs(identity.getBoundingClientRect().top - peer.getBoundingClientRect().top) <= 1 : null, activityText: slot?.textContent.trim() ?? '', docked: document.querySelector('#pending-requests .request') !== null, goalAbsent: !preview }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), composerInside: (decodeBoolean)(record["composerInside"]), draft: (decodeNumber)(record["draft"]), transcript: (decodeNumber)(record["transcript"]), targets: (decodeArray(decodeString))(record["targets"]), identityVisible: (decodeNullable(decodeUnion(decodeLiteral(false), decodeLiteral(true))))(record["identityVisible"]), identityLine: (decodeNullable(decodeUnion(decodeLiteral(false), decodeLiteral(true))))(record["identityLine"]), activityText: (decodeString)(record["activityText"]), docked: (decodeBoolean)(record["docked"]), goalAbsent: (decodeBoolean)(record["goalAbsent"]) } })
      expect(shell.overflow).toBe(false)
      expect(shell.composerInside).toBe(true)
      expect(shell.draft).toBeGreaterThanOrEqual(44)
      expect(shell.transcript).toBeGreaterThanOrEqual(height * 0.3)
      expect(shell.targets).toEqual([])
      expect(shell.activityText).toBe("")
      expect(shell.docked).toBe(true)
      if (width < 768) {
        expect(shell.identityVisible).toBe(true)
        expect(shell.identityLine).toBe(true)
      }
      expect(shell.goalAbsent).toBe(true)
      expect(await page.evaluate(`(() => { const root=document.querySelector('.workspace__main .composer'), controls=[...root.querySelectorAll('button')].filter(e=>e.getClientRects().length && e.getBoundingClientRect().width>0 && getComputedStyle(e).visibility==='visible' && !e.closest('[inert]')), hit=(a,b)=>a.left<b.right && b.left<a.right && a.top<b.bottom && b.top<a.bottom, name=e=>(e.getAttribute('aria-label')||e.textContent)+' '+JSON.stringify(e.getBoundingClientRect().toJSON()); return controls.flatMap((e,i)=>controls.slice(i+1).filter(other=>hit(e.getBoundingClientRect(),other.getBoundingClientRect())).map(other=>name(e)+' / '+name(other))) })()`)).toEqual([])
      await capture(page, `mobile-shell-${width}-${theme}`)
      await page.evaluate(`document.querySelector('.workspace__main .composer [aria-label="Open Team"]').click()`)
      await wait(page, `document.querySelector('#session-companion-panel .session-status__active-goal') !== null`)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__active-goal').textContent`)).toContain('Goal active')
    } finally { await page.close() }
  }, 120_000)
}

test("compact composer preserves prediction, attachments and dock actions", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(320, 700)
    await page.setCoarsePointer(true)
    await openComposer(page, "light")
    await page.evaluate(`window.composerPrediction('Run focused checks')`)
    await wait(page, `document.querySelector('.composer__use-prediction') !== null`)
    expect(await page.evaluate(`(() => { const prediction=document.querySelector('.composer__use-prediction'), dock=document.querySelector('.composer__dock-toggle'), a=prediction.getBoundingClientRect(), b=dock.getBoundingClientRect(); return a.width>=44 && a.height>=44 && b.width>=44 && b.height>=44 && (a.right<=b.left || b.right<=a.left || a.bottom<=b.top || b.bottom<=a.top) })()`)).toBe(true)
    await page.evaluate(`(() => { const input=document.querySelector('.composer__file-input'), files=new DataTransfer(); files.items.add(new File(['sample'], 'sample.txt', {type:'text/plain'})); input.files=files.files; input.dispatchEvent(new Event('change',{bubbles:true})) })()`)
    await wait(page, `document.querySelector('.composer__attachment') !== null`)
    expect(await page.evaluate(`(() => { const file=document.querySelector('.composer__attachment').getBoundingClientRect(), actions=document.querySelector('.composer__actions').getBoundingClientRect(); return file.bottom<=actions.top || actions.bottom<=file.top || file.right<=actions.left || actions.right<=file.left })()`)).toBe(true)
    await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
    await wait(page, `document.querySelector('.composer--collapsed') !== null`)
    await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
    await wait(page, `document.querySelector('.composer--collapsed') === null`)
    expect(await page.evaluate(`document.querySelector('.composer__attachment') !== null`)).toBe(true)
  } finally { await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`).catch(() => {}); await page.close() }
}, 30_000)

test("send follows the draft, a missing connection disables editing without hiding policy, and catalog failure keeps a 44px retry", async () => {
  for (const [width, height] of viewports) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      if (width < 768) await page.setCoarsePointer(true)
      await openComposer(page, "light")
      const send = `document.querySelector('${composer} button[aria-label="Send prompt"]')`
      expect(await page.evaluate(`${send}.disabled`)).toBe(true)
      await type(page, `${composer} textarea`, "Check the mobile layout")
      expect(await page.evaluate(`${send}.disabled`)).toBe(false)
      await page.evaluate(`window.composerPredictionEnabled(false)`)
      expect(await page.evaluate(`({ field: document.querySelector('${composer} textarea').disabled, send: ${send}.disabled, attach: [...document.querySelectorAll('${composer} .composer-shortcuts [role="menuitem"]')].find(item => item.textContent.trim() === 'Attach a file').disabled, autonomy: document.querySelector('${composer} .session-status__autonomous-trigger').disabled, label: document.querySelector('${composer} .session-status__autonomous-trigger').getAttribute('aria-label') })`)).toEqual({ field: true, send: true, attach: true, autonomy: false, label: "Approval: Always Ask" })
      await page.evaluate(`window.composerPredictionEnabled(true); window.composerFailCatalogs()`)
      await wait(page, `document.querySelector('${composer} button[aria-label="Retry agent and model catalog"]') !== null`)
      expect(await page.evaluate(`(() => { const retry = document.querySelector('${composer} button[aria-label="Retry agent and model catalog"]').getBoundingClientRect(), row = document.querySelector('${composer} .composer__row').getBoundingClientRect(), trigger = document.querySelector('${composer} .composer__mobile-trigger'); return { height: retry.height, inside: retry.left >= row.left - 1 && retry.right <= row.right + 1, trigger: trigger === null || trigger.disabled } })()`)).toMatchObject({ inside: true, trigger: true })
      if (width < 768) expect(await page.evaluate(`document.querySelector('${composer} button[aria-label="Retry agent and model catalog"]').getBoundingClientRect().height`)).toBeGreaterThanOrEqual(44)
      await page.evaluate(`window.composerSetUpload(40)`)
      await wait(page, `document.querySelector('${composer} .composer__upload') !== null`)
      expect(await page.evaluate(`({ text: document.querySelector('${composer} .composer__upload').innerText, cancel: document.querySelector('${composer} .composer__upload button').getBoundingClientRect().height, overflow: document.documentElement.scrollWidth > innerWidth })`)).toMatchObject({ overflow: false })
      if (width < 768) expect(await page.evaluate(`document.querySelector('${composer} .composer__upload button').getBoundingClientRect().height`)).toBeGreaterThanOrEqual(44)
    } finally { await page.close() }
  }
}, 90_000)

test("below tablet width the approval chip toggles in place and Goal opens a named focus-contained sheet; wider widths keep the Goal popover", async () => {
  for (const reduced of [false, true]) for (const width of [320, 390, 820]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 844)
      if (width < 768) await page.setCoarsePointer(true)
      await page.setReducedMotion(reduced)
      await openComposer(page, "dark")
      await page.evaluate(`window.composerSetGoalStatus('active')`)
      await wait(page, `document.querySelector('${composer} .session-status__goal-trigger')?.getAttribute('aria-label') === 'Goal active'`)
      const autonomy = `document.querySelector('${composer} .session-status__autonomous-trigger')`
      const overflow = `document.querySelector('${composer} .composer-toolbar__more:not([hidden])')`
      if (width < 768) await wait(page, `${overflow} !== null`)
      await page.evaluate(`if (${overflow}?.getAttribute('aria-expanded') === 'false') ${overflow}.click()`)
      await wait(page, `!${autonomy}.closest('[inert]') && getComputedStyle(${autonomy}).visibility === 'visible'`)
      await page.evaluate(`window.composerSetModes({ permissions: 'auto', guardrails: 'auto', answers: 'auto' })`)
      await wait(page, `${autonomy}.querySelector('.session-status__autonomous-label')?.textContent === 'Auto'`)
      await page.evaluate(`${autonomy}.focus(); ${autonomy}.click()`)
      await wait(page, `${autonomy}.querySelector('.session-status__autonomous-label')?.textContent === 'Always Ask'`)
      expect(await page.evaluate(`document.querySelector('dialog[open]')`)).toBeNull()
      expect(await page.evaluate(`document.activeElement === ${autonomy}`)).toBe(true)

      const goal = `document.querySelector('${composer} .session-status__goal-trigger')`
      await page.evaluate(`${goal}.focus(); ${goal}.click()`)
      await wait(page, `${goal}.getAttribute('aria-expanded') === 'true'`)
      if (width < 768) {
        await wait(page, `document.querySelector('dialog.overlay--confirm[open]') !== null`)
        await settle(page)
        expect(await page.evaluate(`({ label: document.querySelector('dialog.overlay--confirm').getAttribute('aria-label'), text: document.querySelector('.session-status__goal-sheet').textContent, inside: (() => { const rect = document.querySelector('dialog.overlay--confirm .overlay__surface').getBoundingClientRect(); return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight })(), stop: document.querySelector('.session-status__goal-sheet button').getBoundingClientRect().height })`)).toMatchObject({ label: "Goal", inside: true })
        expect(await page.evaluate(`document.querySelector('.session-status__goal-sheet').textContent`)).toContain("Finish task")
        expect(await page.evaluate(`document.querySelector('.session-status__goal-sheet button').getBoundingClientRect().height`)).toBeGreaterThanOrEqual(44)
        for (let step = 0; step < 4; step += 1) {
          await page.pressKey("Tab", "Tab", 9)
          expect(await page.evaluate(`document.querySelector('dialog.overlay--confirm').contains(document.activeElement)`)).toBe(true)
        }
        await capture(page, `mobile-goal-sheet-${width}-${reduced ? "reduced" : "motion"}`)
        if (await page.evaluate(`!!document.querySelector('dialog.overlay--confirm[open] [role="tooltip"]')`)) {
          await page.pressEscape()
          await wait(page, `!!document.querySelector('dialog.overlay--confirm[open]') && !document.querySelector('[role="tooltip"]')`)
        }
        await page.pressEscape()
        await wait(page, `document.querySelector('dialog.overlay--confirm') === null`)
      } else {
        await wait(page, `document.querySelector('.session-status__goal-popover') !== null`)
        expect(await page.evaluate(`document.querySelector('dialog.overlay--confirm') === null`)).toBe(true)
        await page.pressEscape()
        await wait(page, `document.querySelector('.session-status__goal-popover') === null`)
      }
      expect(await page.evaluate(`document.activeElement === ${goal}`)).toBe(true)
      await wait(page, `${goal}.getAttribute('aria-expanded') === 'false'`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 120_000)

test("the agent and model sheet follows native viewport resize", async () => {
  for (const width of [320, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 844)
      await page.setCoarsePointer(true)
      await openComposer(page, "light")
      const controls = await page.evaluate(`(() => { const actions = document.querySelector('${composer} .mini-composer__send').getBoundingClientRect(), summary = document.querySelector('${composer} .composer__mobile-trigger').getBoundingClientRect(); return { actions: actions.width >= 44 && actions.height >= 44, summary: summary.height >= 44 } })()`)
      expect(controls).toEqual({ actions: true, summary: true })
      await page.evaluate(`document.querySelector('${composer} .composer__mobile-trigger').click()`)
      await wait(page, `document.querySelector('.composer__selection-sheet') !== null`)
      await settle(page)
      await page.setViewport(width, 420)
      await wait(page, `visualViewport.height === 420 && document.querySelector('.overlay--agent-model .overlay__surface').getBoundingClientRect().bottom <= visualViewport.offsetTop + visualViewport.height + 1`)
      const sheet = await page.evaluate(`(() => { const node = document.querySelector('.overlay--agent-model'), rect = node.querySelector('.overlay__surface').getBoundingClientRect(); return { top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right, modal: node.getAttribute('aria-modal'), viewportTop: visualViewport.offsetTop, viewportBottom: visualViewport.offsetTop + visualViewport.height } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), modal: (decodeNullable(decodeString))(record["modal"]), viewportTop: (decodeNumber)(record["viewportTop"]), viewportBottom: (decodeNumber)(record["viewportBottom"]) } })
      expect(sheet.modal).toBe("true")
      expect(sheet.left).toBeGreaterThanOrEqual(0)
      expect(sheet.right).toBeLessThanOrEqual(width)
      expect(sheet.top).toBeGreaterThanOrEqual(sheet.viewportTop)
      expect(sheet.bottom).toBeLessThanOrEqual(sheet.viewportBottom + 1)
      await page.pressEscape()
      expect(await page.evaluate(`document.activeElement?.className`)).toBe("composer__mobile-trigger")
      await page.evaluate(`document.querySelector('${composer} textarea').focus()`)
      await wait(page, `document.querySelector('.composer__selection-sheet') === null`)
      expect(await page.evaluate(`document.activeElement === document.querySelector('${composer} textarea')`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("the todo summary starts compact on phones, names its progress and keeps the saved preference for wider widths", async () => {
  for (const [width, height] of [[320, 700], [390, 844], [1440, 900]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      if (width < 768) await page.setCoarsePointer(true)
      await page.injectOnNewDocument(`localStorage.setItem('ycoding.remote.todo.expanded', 'true')`)
      await page.navigate(`http://127.0.0.1:${port}/verify/todo-fixture.html`)
      await wait(page, `document.querySelector('.todo-panel__toggle') !== null`)
      const toggle = `document.querySelector('.todo-panel__toggle')`
      expect(await page.evaluate(`${toggle}.getAttribute('aria-label')`)).toBe("Todo list: 3/8 done, current: Current work")
      expect(await page.evaluate(`${toggle}.getAttribute('aria-expanded')`)).toBe(width < 768 ? "false" : "true")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      if (width >= 768) continue
      expect(await page.evaluate(`${toggle}.getBoundingClientRect().height`)).toBeGreaterThanOrEqual(44)
      await page.evaluate(`${toggle}.click()`)
      expect(await page.evaluate(`${toggle}.getAttribute('aria-expanded')`)).toBe("true")
      expect(await page.evaluate(`(() => { const list = document.querySelector('.todo-panel__list'); return list.getBoundingClientRect().height <= Math.min(176, innerHeight * 0.24) + 1 })()`)).toBe(true)
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.todo.expanded')`)).toBe("true")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

async function openComposer(page: Page, theme: string) {
  await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
  await wait(page, `document.querySelector('${composer} .composer__row') !== null && document.querySelector('${composer} .session-status__goal-trigger') !== null`)
  await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
  await wait(page, `document.querySelector('${composer} button[aria-label="Send prompt"]') !== null`)
}

async function settle(page: Page) {
  await page.evaluate(`document.fonts.ready.then(() => Promise.all(document.getAnimations().filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => undefined)))).then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
}

async function capture(page: Page, name: string) {
  await settle(page)
  await page.evaluate(`document.querySelectorAll('.composer-fixture > button').forEach(button => { button.style.display = 'none' })`)
  await Bun.write(join(captures, `${name}.png`), Buffer.from(await page.screenshot(), "base64"))
}

async function type(page: Page, selector: string, text: string) {
  await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(selector)}); field.focus(); field.value = ${JSON.stringify(text)}; field.setSelectionRange(field.value.length, field.value.length); field.dispatchEvent(new InputEvent('input', { bubbles: true })); })()`)
}

async function wait(page: Page, expression: string) {
  for (let index = 0; index < 50; index++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out: ${expression}`)
}

async function ready() { return fetch(`http://127.0.0.1:${port}/verify/composer-fixture.html`).then((response) => response.ok, () => false) }
