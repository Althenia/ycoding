import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeDictionary, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4603
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((result) => result.ok, () => false)) { browser = await launchBrowser(browserPath, 1440, 900); return }
    await Bun.sleep(100)
  }
  throw new Error("Projects fixture did not start")
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited }, 30_000)

async function until(page: Page, expression: string, timeout = 8_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) { if (await page.evaluate(expression)) return; await Bun.sleep(40) }
  throw new Error(`Projects did not settle: ${expression}`)
}
async function open(width = 1440, extra = "", theme = "light", reducedMotion = false) {
  const page = await browser!.openPage()
  await page.setViewport(width, 900)
  if (width < 768) await page.setCoarsePointer(true)
  if (reducedMotion) await page.setReducedMotion(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-${width < 768 ? 390 : 1440}&${extra}`)
  await until(page, `!!document.querySelector('.projects')`, 42_000)
  await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
  return page
}
const button = (name: string) => `[...document.querySelectorAll('button,a')].filter(e=>e.getClientRects().length && !e.closest('[inert]')).find(e=>(e.getAttribute('aria-label')||e.textContent).trim()===${JSON.stringify(name)})`
const click = (page: Page, name: string) => page.evaluate(`${button(name)}.click()`)
async function openCreateDisclosure(page: Page, prefix: "Workspace" | "Master session") {
  await until(page, `[...document.querySelectorAll('form.project-create details > summary')].some(el=>el.getClientRects().length>0 && el.textContent.trim().startsWith(${JSON.stringify(prefix)}))`)
  await page.evaluate(`(()=>{const summary=[...document.querySelectorAll('form.project-create details > summary')].find(el=>el.getClientRects().length>0 && el.textContent.trim().startsWith(${JSON.stringify(prefix)}));const details=summary.closest('details');if(!details.open)summary.click()})()`)
  await until(page, `[...document.querySelectorAll('form.project-create details > summary')].find(el=>el.textContent.trim().startsWith(${JSON.stringify(prefix)}))?.closest('details')?.open===true`)
}
const setField = (page: Page, label: string, value: string) => page.evaluate(`(()=>{const el=[...document.querySelectorAll('label')].find(e=>e.textContent.includes(${JSON.stringify(label)}) || e.querySelector('input,textarea')?.getAttribute('placeholder')===${JSON.stringify(label)}).querySelector('input,textarea');el.value=${JSON.stringify(value)};el.dispatchEvent(new InputEvent('input',{bubbles:true}))})()`)
async function chooseKnownDirectory(page: Page) {
  await until(page, `!!${button("Known directory")}`)
  await click(page, "Known directory")
  await page.evaluate(`[...document.querySelectorAll('[role=option]')].find(option=>option.textContent.trim()==='/workspace/ycoding').click()`)
}
const typeDirectory = (page: Page, value: string) => page.evaluate(`(()=>{const field=document.getElementById('project-directory-path');field.value=${JSON.stringify(value)};field.dispatchEvent(new InputEvent('input',{bubbles:true}))})()`)
const mutations = (page: Page, operation: string) => page.evaluate(`window.remoteMutationReport().filter(x=>x.operation===${JSON.stringify(operation)})`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, input: (decodeRecord)(record["input"]) } }))
const sessionCounts = (page: Page) => page.evaluate(`(()=>{
  const root=document.querySelector('.project-desktop .project-panel')
  const live=Object.fromEntries([...root.querySelectorAll('.project-summary .project-live')].map(e=>[e.dataset.state,Number(e.textContent.match(/\\d+/)[0])]))
  return {tab:Number(root.querySelector('[aria-label="Project sessions"]').textContent.match(/\\d+/)[0]),rows:root.querySelectorAll('.project-member').length,live}
})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, tab: (decodeNumber)(record["tab"]), rows: (decodeNumber)(record["rows"]), live: (decodeDictionary(decodeNumber))(record["live"]) } })
const panel = (width: number) => width < 1024 ? "dialog .project-panel" : ".project-desktop .project-panel"
const projectHomeButton = (groupID = "cgrp_release") => `document.querySelector('.project-box[data-project-id=${JSON.stringify(groupID)}] .project-box__link--accent')`
async function openProjectHome(page: Page, groupID = "cgrp_release") {
  await until(page, `document.querySelectorAll('.project-box').length===2`)
  await page.evaluate(`${projectHomeButton(groupID)}.click()`)
  await until(page, `!!document.querySelector('.project-home')`)
}
async function openProject(page: Page, width = 1440) {
  await until(page, `document.querySelectorAll('.project-box').length===2`)
  await click(page, "Open Master conversation for Release train")
  await until(page, `!!${button("Project")}`)
  await click(page, "Project")
  await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release train')`)
  await until(page, `document.querySelectorAll('${panel(width)} .project-member').length===5`)
}
async function openMasterFromProjectHome(page: Page, name: string) {
  await until(page, `!!document.querySelector('.project-home') && document.querySelector('.projects')?.textContent.includes(${JSON.stringify(name)})`)
  await click(page, `Open Master conversation for ${name}`)
  await until(page, `!!${button("Project")}`)
  if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
  await until(page, `document.querySelector('.project-context')?.textContent.includes(${JSON.stringify(`Master of ${name}`)})`)
}

async function openSheet(page: Page) {
  await until(page, `document.querySelector('.top-bar__switcher') !== null`)
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await until(page, `document.querySelector('.overlay--sessions-sheet') !== null`)
}
async function closeSheet(page: Page) {
  await page.pressEscape()
  await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)
}

async function dismissProjectDialog(page: Page, label = "Release train", expectTooltip?: boolean) {
  const writes = await page.evaluate(`window.remoteMutationReport()`)
  expect(await page.evaluate(`Array.from(document.querySelectorAll('dialog[open]'), dialog => dialog.ariaLabel)`)).toEqual([label])
  await page.evaluate(`window.addEventListener('keydown', () => {
    const dialog = document.querySelector('dialog[open]'), trigger = document.activeElement
    const tip = dialog.querySelector('[role="tooltip"]')
    window.projectEscape = { dialog, trigger, tip, described: tip && trigger.getAttribute('aria-describedby')?.split(' ').includes(tip.id) }
  }, { capture: true, once: true })`)
  await page.pressEscape()
  const tooltip = await page.evaluate(`!!window.projectEscape.tip`, decodeBoolean)
  if (expectTooltip !== undefined) expect(tooltip).toBe(expectTooltip)
  if (tooltip) {
    expect(await page.evaluate(`(() => {
      const { dialog, trigger, tip, described } = window.projectEscape
      return described && dialog === document.querySelector('dialog[open]') && trigger === document.activeElement &&
        !dialog.querySelector('[role="tooltip"]') && !trigger.getAttribute('aria-describedby')?.split(' ').includes(tip.id)
    })()`)).toBe(true)
    await page.pressEscape()
  }
  await until(page, `!document.querySelector('dialog[open],dialog.project-sheet,dialog.project-dialog')`)
  expect(await page.evaluate(`document.activeElement === ${button("Project")} && document.activeElement.matches('.project-context-toggle')`)).toBe(true)
  expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual(writes)
}

const identity = "Project identity details"
const overview = "Project overview details"
const controlled = (name: string) => `document.getElementById(${button(name)}?.getAttribute('aria-controls'))`
const expanded = (name: string) => `${button(name)}?.getAttribute('aria-expanded')`
const usable = (name: string) => `!!${button(name)} && !${button(name)}.disabled`

async function disclosure(page: Page, name: string, open: boolean) {
  expect(await page.evaluate(expanded(name)), name).toBe(String(open))
  await until(page, `${controlled(name)}?.inert === ${!open} && ${controlled(name)}.getAnimations({subtree:true}).every(animation => animation.playState !== 'running')`)
  const id = await page.evaluate(`${button(name)}.getAttribute('aria-controls')`)
  expect(id).toBeTruthy()
  expect(await page.evaluate(`[...document.querySelectorAll('[id]')].filter(node => node.id === ${JSON.stringify(id)}).length`)).toBe(1)
  return id
}

describe("Projects", () => {
  test("Home refreshes a scoped decision in place without replacing or swapping same-key rows", async () => {
    const page = await open(1440, "scopedDecisions=1")
    const home = `document.querySelector('.project-home')`
    const rows = `Array.from(${home}.querySelectorAll('[data-section="decisions"] li'))`
    const contents = () => page.evaluate(`${rows}.map(row => Array.from(row.children, field => field.textContent))`)
    const global = ["Destination", "Local build", "Revision 1"]
    try {
      await openProjectHome(page)
      await until(page, `${home}?.textContent.includes('publication-1') || ${home}?.textContent.includes('Project publication is unreadable')`)
      expect(await contents()).toEqual([global, ["Destination", "Preview build", "Revision 1 · Work work_checkout"]])
      await page.evaluate(`window.originalDecisions=${rows}; window.readStart=requestLog.length; window.remoteProjectPublication('ready')`)
      await until(page, `${home}.textContent.includes('publication-2')`)
      expect(await contents()).toEqual([global, ["Destination", "Test build", "Revision 2 · Work work_checkout · Supersedes revision 1"]])
      expect(await page.evaluate(`${rows}.every((row, index) => row === window.originalDecisions[index])`)).toBe(true)
      expect(await page.evaluate(`requestLog.slice(readStart).filter(x => x.operation==='coordination.continuity').map(x => x.input)`)).toEqual([{ groupID: "cgrp_release" }])
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 60_000)

  test("Home is the same wide and phone brief, with keyboard navigation and a retained Master draft", async () => {
    for (const [width, theme] of [[1440, "light"], [320, "dark"]] as const) {
      const page = await open(width, "", theme)
      const home = `document.querySelector('.project-home')`
      const master = "Open Master conversation for Release train"
      try {
        await until(page, `document.querySelectorAll('.project-box').length===2`)
        if (width < 768) {
          await page.evaluate(`${projectHomeButton()}.focus()`)
          await page.pressKey("Enter", "Enter", 13, "\r")
        } else {
          await page.evaluate(`${projectHomeButton()}.click()`)
        }
        await until(page, `${home}?.innerText.includes('Release the checkout API')`)
        expect(await page.evaluate(`Array.from(${home}.querySelectorAll('h3'), x => x.textContent)`)).toEqual(["Outcome", "Next", "Priorities & blocks", "Responsibilities", "Verified results", "Inbox", "Recorded decisions", "Project context"])
        expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth && Array.from(${home}.querySelectorAll('section')).every(section => section.scrollWidth <= section.clientWidth)`)).toBe(true)
        expect(await page.evaluate(`!!${home}.closest('dialog[open]')`)).toBe(false)
        expect(await page.evaluate(`${home}.querySelector('[data-section="verified"]').innerText`)).toContain("Documentation and links checked")
        expect(await page.evaluate(`document.querySelectorAll('.projects-detail__tabs').length`)).toBe(0)
        const homeAction = (label: string) => `Array.from(document.querySelectorAll('.projects-detail button'), x => x).find(x => x.textContent.trim() === ${JSON.stringify(label)})`
        await page.evaluate(`${homeAction("Members")}.focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await until(page, `document.querySelectorAll('.projects-detail .project-member').length === 5`)
        await page.evaluate(`${homeAction("Project Home")}.focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await until(page, `${home}?.innerText.includes('Release the checkout API')`)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/project-home-${width}-${theme}.png`, Buffer.from(await page.screenshot(), "base64"))
        const mutationsBefore = await page.evaluate(`window.remoteMutationReport()`)
        await page.evaluate(`${button(master)}.focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await until(page, `!!${button("Project")} && !!document.querySelector('.composer-resident textarea')`)
        expect(await page.evaluate(`new URL(location.href).searchParams.get('session_id')`)).toBe("ses_lead")
        await page.evaluate(`(()=>{const field=document.querySelector('.composer-resident textarea'); field.value='Retain the Master draft'; field.dispatchEvent(new InputEvent('input',{bubbles:true})); window.originalProjectDraft=field})()`)
        await page.evaluate(`window.remoteProjectTextDelta()`)
        await until(page, `document.body.innerText.includes('Streaming Project text')`)
        await click(page, "Project")
        await until(page, `!!${button("Project home")}`)
        await click(page, "Project home")
        await until(page, `${home}?.innerText.includes('Release the checkout API') && window.originalProjectDraft.closest('[inert]') !== null`)
        expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`)).toBe("cgrp_release")
        await click(page, master)
        await until(page, `!!document.querySelector('.composer-resident:not([inert]) textarea')`)
        const snapshots = await page.evaluate(`window.remoteOperationReport().operations['session.snapshot']`, decodeNumber)
        await click(page, "Simulate disconnect and reconnect")
        await until(page, `window.remoteOperationReport().operations['session.snapshot']>${snapshots} && !!${button("Project")}`)
        expect(await page.evaluate(`new URL(location.href).searchParams.get('session_id')`)).toBe("ses_lead")
        expect(await page.evaluate(`document.querySelector('.composer-resident textarea') === window.originalProjectDraft && window.originalProjectDraft.value === 'Retain the Master draft'`)).toBe(true)
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual(mutationsBefore)
      } finally { await page.close() }
    }
  }, 60_000)

  for (const leave of ["All projects", "browser Back"] as const) test(`${leave} on a phone returns to the list with focus on the Project it came from`, async () => {
    const page = await open(390)
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      const groupID = await page.evaluate(`document.querySelectorAll('.project-box')[1].dataset.projectId`, decodeString)
      await page.evaluate(`${projectHomeButton(groupID)}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `!!document.querySelector('.project-home') && new URL(location.href).searchParams.get('group_id')===${JSON.stringify(groupID)}`)
      if (leave === "All projects") {
        await page.evaluate(`(() => { const more = document.querySelector('.project-focus__more'); more.open = true; const back = [...more.querySelectorAll('button')].find((button) => button.textContent.trim() === 'All projects'); back.focus() })()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
      } else await page.evaluate(`history.back()`)
      await until(page, `!document.querySelector('.project-home') && document.querySelectorAll('.project-box').length===2`)
      expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`)).toBeNull()
      await until(page, `document.activeElement===${projectHomeButton(groupID)}`)
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 45_000)

  test("Home reconciles inventory and reconnect without scrolling away or reading on streaming deltas", async () => {
    const page = await open()
    const home = `document.querySelector('.project-home')`
    const readCount = () => page.evaluate(`window.remoteOperationReport().operations['coordination.continuity']`, decodeNumber)
    try {
      await openProjectHome(page)
      await until(page, `${home}?.textContent.includes('publication-1')`)
      const action = button("Open session Test runner to review")
      await page.evaluate(`${action}.scrollIntoView({block:'center',behavior:'instant'}); ${action}.focus(); window.focusedInboxAction = document.activeElement`)
      const position = () => page.evaluate(`window.focusedInboxAction.getBoundingClientRect().top - window.focusedInboxAction.closest('.workspace__scroll').getBoundingClientRect().top`, decodeNumber)
      const anchor = await position()
      const before = await readCount()
      await page.evaluate(`window.remoteProjectTextDelta()`)
      expect(await readCount()).toBe(before)
      await page.evaluate(`window.remoteProjectPublication('truncated')`)
      await until(page, `${home}?.textContent.includes('publication-2')`)
      expect(await page.evaluate(`document.activeElement === window.focusedInboxAction`)).toBe(true)
      expect(await page.evaluate(`${home}.textContent`)).toContain("partial publication")
      expect(Math.abs(await position() - anchor)).toBeLessThanOrEqual(1)
      await page.evaluate(`window.remoteProjectPublication('error')`)
      await until(page, `${home}?.textContent.includes('Showing the last confirmed publication')`)
      expect(await page.evaluate(`${home}.textContent`)).toContain("Release the checkout API")
      await page.evaluate(`window.remoteProjectPublication('refused')`)
      await until(page, `${home}?.textContent.includes('Project publication access revoked')`)
      expect(await page.evaluate(`${home}.textContent`)).not.toContain("Release the checkout API")
      await page.evaluate(`window.remoteProjectPublication('mismatch')`)
      await until(page, `${home}?.textContent.includes('different Project revision')`)
      expect(await page.evaluate(`${home}.textContent`)).not.toContain("Release the checkout API")
      await page.evaluate(`window.remoteProjectPublication('ready')`)
      await until(page, `${home}?.textContent.includes('publication-6')`)
      const reconnect = await readCount()
      await click(page, "Simulate disconnect and reconnect")
      await until(page, `${home}?.textContent.includes('Disconnected. Showing the last confirmed')`)
      expect(await page.evaluate(`${action}.getAttribute('aria-disabled')`)).toBe("true")
      expect(Math.abs(await position() - anchor)).toBeLessThanOrEqual(1)
      await until(page, `window.remoteOperationReport().operations['coordination.continuity']>${reconnect} && ${action}.getAttribute('aria-disabled')==='false'`)
      expect(await page.evaluate(`${home}.textContent`)).toContain("publication-6")
      expect(await page.evaluate(`document.activeElement === window.focusedInboxAction`)).toBe(true)
      expect(Math.abs(await position() - anchor)).toBeLessThanOrEqual(1)
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 45_000)

  for (const approach of ["focus then scroll", "Tab"]) test(`Home keeps the wide retry action visible after ${approach}`, async () => {
    const page = await open(1440, "scopedDecisions=1", "light", true)
    const home = `document.querySelector('.project-home')`
    const inbox = button("Open session Test runner to review")
    const refresh = button("Refresh publication")
    const geometry = () => page.evaluate(`(() => {
      const action = window.retryAction, port = action.closest('.workspace__scroll')
      const box = action.getBoundingClientRect(), bounds = port.getBoundingClientRect()
      return { top: box.top - bounds.top, clearance: bounds.bottom - box.bottom, scroll: port.scrollTop,
        focused: action === document.activeElement && action === ${refresh},
        visible: box.top >= bounds.top && box.bottom <= bounds.bottom && action.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)),
        overflow: document.documentElement.scrollWidth - innerWidth }
    })()`, value => {
      const result = decodeRecord(value)
      return { ...result, top: decodeNumber(result.top), scroll: decodeNumber(result.scroll) }
    })
    try {
      await openProjectHome(page)
      await until(page, `${home}?.innerText.includes('publication-1') && !!${inbox}`)
      const route = await page.evaluate(`location.href`)
      await page.evaluate(`document.fonts.ready.then(() => { const action = ${inbox}; action.focus({preventScroll:true}); action.scrollIntoView({block:'center',behavior:'instant'}) })`)
      await page.evaluate(`window.remoteProjectPublication('truncated')`)
      await until(page, `${home}.innerText.includes('partial publication')`)
      await click(page, "Simulate disconnect and reconnect")
      await until(page, `${home}.innerText.includes('Disconnected.') && ${inbox}.ariaDisabled==='true'`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `${inbox}.ariaDisabled==='false' && ${home}.innerText.includes('Publication read at')`)
      await page.evaluate(`window.coordinationListFailure=true; window.coordinationRefresh()`)
      await until(page, `${home}.innerText.includes('The Project roster refresh failed') && ${inbox}.ariaDisabled==='true'`)
      expect(await page.evaluate(`document.activeElement === ${inbox}`)).toBe(true)
      if (approach === "Tab") {
        for (let i = 0; i < 12; i++) {
          if (await page.evaluate(`document.activeElement === ${refresh}`)) break
          await page.pressKey("Tab", "Tab", 9)
        }
      } else {
        await page.evaluate(`${home}.querySelector('.project-home__freshness').scrollIntoView({block:'center',behavior:'instant'})`)
        await page.evaluate(`(() => { const action = ${refresh}; action.focus({preventScroll:true}); action.scrollIntoView({block:'center',behavior:'instant'}) })()`)
      }
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
      await page.evaluate(`window.retryAction=document.activeElement; window.coordinationListFailure=false; window.beforeRetry=requestLog.length`)
      const before = await geometry()
      expect(before).toMatchObject({ focused: true, visible: true, overflow: 0 })
      expect(before.scroll).toBeGreaterThan(0)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `${inbox}.ariaDisabled==='false' && ${home}.innerText.includes('Publication read at') && ${home}.innerText.includes('publication-2')`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
      const after = await geometry()
      console.log("Project retry", approach, JSON.stringify({ before, after }))
      expect(await page.evaluate(`location.href`)).toBe(route)
      expect(await page.evaluate(`requestLog.slice(beforeRetry).filter(x => x.operation.startsWith('coordination.')).map(x => JSON.stringify([x.operation, x.input ?? null])).sort()`)).toEqual([
        ["coordination.continuity", { groupID: "cgrp_release" }], ["coordination.get", { groupID: "cgrp_release" }],
        ["coordination.get", { groupID: "cgrp_docs" }], ["coordination.list", null], ["coordination.settings", null],
      ].map(read => JSON.stringify(read)).sort())
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      expect(after).toMatchObject({ focused: true, visible: true, overflow: 0 })
      expect(after.scroll).toBeLessThan(before.scroll)
      expect(Math.abs(after.top - before.top)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 45_000)

  test("Home keeps the focused phone Inbox in place through partial reconnect and roster retry", async () => {
    const page = await open(320)
    const inbox = button("Open session Test runner to review")
    const home = `document.querySelector('.project-home')`
    const position = () => page.evaluate(`window.inboxAction.getBoundingClientRect().top - window.inboxAction.closest('.workspace__scroll').getBoundingClientRect().top`, decodeNumber)
    try {
      await openProjectHome(page)
      await until(page, `${home}?.innerText.includes('publication-1')`)
      await page.evaluate(`document.fonts.ready.then(() => Promise.allSettled(document.querySelector('.projects').getAnimations({subtree:true}).filter(a=>a.effect.getComputedTiming().iterations!==Infinity).map(a=>a.finished))).then(()=>undefined)`)
      await page.evaluate(`window.inboxAction=${inbox}; inboxAction.focus({preventScroll:true}); inboxAction.scrollIntoView({block:'center',behavior:'instant'})`)
      const top = await position()
      const checkAnchor = async () => {
        expect(await page.evaluate(`document.activeElement===window.inboxAction && window.inboxAction===${inbox}`)).toBe(true)
        expect(Math.abs(await position() - top)).toBeLessThanOrEqual(1)
      }
      await page.evaluate(`window.remoteProjectPublication('truncated')`)
      await until(page, `${home}.innerText.includes('partial publication')`)
      await checkAnchor()
      await click(page, "Simulate disconnect and reconnect")
      await until(page, `${home}.innerText.includes('Disconnected.') && inboxAction.ariaDisabled==='true'`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await checkAnchor()
      await until(page, `inboxAction.ariaDisabled==='false' && ${home}.innerText.includes('Publication read at')`)
      await checkAnchor()
      await page.evaluate(`window.coordinationListFailure=true; window.coordinationRefresh()`)
      await until(page, `${home}.innerText.includes('The Project roster refresh failed') && inboxAction.ariaDisabled==='true'`)
      await checkAnchor()
      await page.evaluate(`window.coordinationListFailure=false; window.beforeRetry=requestLog.length; ${button("Refresh publication")}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `inboxAction.ariaDisabled==='false' && ${home}.innerText.includes('Publication read at')`)
      expect(await page.evaluate(`requestLog.slice(beforeRetry).filter(x=>x.operation==='coordination.continuity').map(x=>x.input)`)).toEqual([{ groupID: "cgrp_release" }])
      expect(await page.evaluate(`requestLog.slice(beforeRetry).filter(x=>x.operation==='coordination.list').length`)).toBe(1)
      expect(await page.evaluate(`document.activeElement===${button("Refresh publication")}`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 60_000)

  for (const width of [320, 1440]) test(`Home keeps Project names and controls readable at enlarged text at ${width}px`, async () => {
    const page = await open(width)
    try {
      await openProjectHome(page)
      await until(page, `document.querySelector('.project-home')?.innerText.includes('publication-1')`)
      await page.evaluate(`document.fonts.ready.then(() => {
        const root = document.documentElement
        for (const name of ['--yc-size-2xs','--yc-size-xs','--yc-size-sm','--yc-size-md']) root.style.setProperty(name,parseFloat(getComputedStyle(root).getPropertyValue(name))*2+'px')
      })`)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('.project-card__head, .project-card h2, .project-card .project-meta, .project-home__meta, .project-home button, .project-home summary')).filter(node => !node.clientWidth || node.scrollWidth > node.clientWidth+1 || node.scrollHeight > node.clientHeight+1).map(node=>node.className||node.tagName)`)).toEqual([])
    } finally { await page.close() }
  }, 45_000)

  test("the status mark alone signals a failed refresh and exposes its details", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/projects-freshness.html`)
      await until(page, `!!document.querySelector('.project-freshness')`)
      expect(await page.evaluate(`document.querySelector('.project-freshness').textContent`)).toBe("Updating…")
      expect(await page.evaluate(`!!document.querySelector('.project-status button')`)).toBe(false)
      await click(page, "Finish initial read")
      await until(page, `!!document.querySelector('.project-status')`)
      expect(await page.evaluate(`document.querySelector('.project-status').textContent`)).toContain("Active")
      expect(await page.evaluate(`!!document.querySelector('.project-status button')`)).toBe(false)
      await click(page, "Fail refresh")
      const mark = `document.querySelector('.project-status button')`
      await until(page, `!!${mark}`)
      expect(await page.evaluate(`document.querySelector('h1').textContent`)).toBe("Release train")
      expect(await page.evaluate(`document.querySelector('.project-badge').textContent`)).toBe("Master")
      expect(await page.evaluate(`${mark}.textContent`)).toBe("●")
      expect(await page.evaluate(`(() => { const probe = document.createElement('span'); probe.style.color = 'var(--yc-warning-ink)'; document.body.append(probe); const matches = getComputedStyle(${mark}).color === getComputedStyle(probe).color; probe.remove(); return matches })()`)).toBe(true)
      const rect = await page.evaluate(`(() => { const rect = ${mark}.getBoundingClientRect(); return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 } })()`, (value: unknown) => { const record = decodeRecord(value); return { x: decodeNumber(record.x), y: decodeNumber(record.y) } })
      await page.mouse("mouseMoved", rect.x, rect.y)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.project-status__explanation')).display`)).toBe("block")
      await page.mouse("mouseMoved", 0, 0)
      await page.evaluate(`${mark}.focus()`)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.project-status__explanation')).display`)).toBe("block")
      expect(await page.evaluate(`document.querySelector('.project-status__explanation').textContent`)).toContain("showing earlier data")
      expect(await page.evaluate(`document.querySelector('.project-status__explanation').textContent`)).toContain("Updated 10 s ago")
      expect(await page.evaluate(`document.querySelector('.project-status__explanation').textContent`)).toContain("Synthetic read failure")
      expect(await page.evaluate(`document.querySelector('.project-freshness').textContent`)).toContain("Update failed")
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.project-freshness .visually-hidden')).position`)).toBe("absolute")
      await page.evaluate(`${mark}.click()`)
      expect(await page.evaluate(`${mark}.getAttribute('aria-expanded')`)).toBe("true")
      await page.evaluate(`document.querySelector('h1').dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))`)
      expect(await page.evaluate(`${mark}.getAttribute('aria-expanded')`)).toBe("false")
      await page.evaluate(`${mark}.click()`)
      expect(await page.evaluate(`${mark}.getAttribute('aria-expanded')`)).toBe("true")
      await click(page, "Refresh succeeds")
      expect(await page.evaluate(`!!document.querySelector('.project-status button')`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('.project-status').textContent`)).toContain("Active")
    } finally { await page.close() }
  }, 30_000)

  test("Swarm Board rereads for both versions of the authorized Master Session event", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "Expand project coordination")
      await page.evaluate(`document.querySelector('[aria-label="Swarm Board"] summary').click()`)
      const board = `document.querySelector('[aria-label="Swarm Board"] .swarm-board')`
      await until(page, `${board}?.textContent.includes('Release task 0')`)
      const toggle = `${board}.querySelector('[aria-label="Tasks"] .swarm-board__disclosure')`
      const tasks = `document.getElementById(${toggle}.getAttribute('aria-controls'))`
      await page.evaluate(`${toggle}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`${toggle}.getAttribute('aria-expanded') === 'false' && ${tasks}.inert && document.activeElement === ${toggle}`)).toBe(true)
      expect(await page.evaluate(`${board}.querySelector('[aria-label="Hierarchy"] .swarm-board__disclosure').getAttribute('aria-expanded')`)).toBe("true")
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`${toggle}.getAttribute('aria-expanded') === 'true' && !${tasks}.inert`)).toBe(true)
      const reads = await page.evaluate(`window.remoteOperationReport().operations['coordination.board']`, decodeNumber)
      expect(await page.evaluate(`window.remoteBoardUpdate('ses_tests')`)).toBe(false)
      expect(await page.evaluate(`window.remoteBoardUpdate('ses_lead')`)).toBe(true)
      await until(page, `${board}?.textContent.includes('Release task 1')`)
      expect(await page.evaluate(`window.remoteBoardUpdate('ses_lead', 'ses_lead')`)).toBe(true)
      await until(page, `${board}?.textContent.includes('Release task 2')`)
      expect(await page.evaluate(`window.remoteOperationReport().operations['coordination.board']`)).toBe(reads + 2)
    } finally { await page.close() }
  }, 60_000)

  test("the rail uses Project identity and retains the selected Master through refresh", async () => {
    const page = await open()
    try {
      await openProject(page)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .session-list__group')?.textContent.includes('Release train') && document.querySelector('.overlay--sessions-sheet [data-session-id="ses_lead"][aria-pressed="true"]')`)
      await closeSheet(page)
      await page.evaluate(`document.querySelector('.project-heading__refresh').click()`)
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release train')`)
      await openSheet(page)
      expect(await page.evaluate(`!!document.querySelector('.overlay--sessions-sheet [data-session-id="ses_lead"][aria-pressed="true"]') && [...document.querySelectorAll('.overlay--sessions-sheet .session-list__group')].some(group => group.textContent.includes('Release train'))`, decodeBoolean)).toBe(true)
    } finally { await page.close() }
  })

  test("Project starts closed and toggles identity and roster without moving the chat", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "Open Master conversation for Release train")
      const control = `document.querySelector('.top-bar button[aria-label="Project"]')`
      await until(page, `!!document.querySelector('.transcript') && !!document.querySelector('.composer-resident textarea') && !!${control}`)
      expect(await page.evaluate(`${control}?.getAttribute('aria-expanded')`)).toBe("false")
      const visible = `document.querySelector('.project-context')?.getClientRects().length > 0 && document.querySelector('.project-panel')?.getClientRects().length > 0`
      expect(await page.evaluate(visible)).toBe(false)
      expect(await page.evaluate(`${control}.querySelectorAll('svg').length`)).toBe(1)
      const route = await page.evaluate("location.href")
      const requests = await page.evaluate("window.remoteMutationReport()")
      const transcript = "Prepare the release, update the checkout API and draft rollout notes."
      await until(page, `document.querySelector('.transcript')?.textContent.includes(${JSON.stringify(transcript)})`)
      await page.evaluate(`(() => { window.projectChat = ['.workspace__scroll', '.transcript', '.composer-resident textarea'].map(selector => document.querySelector(selector)); const draft = window.projectChat[2]; draft.value = 'Keep this release draft'; draft.dispatchEvent(new InputEvent('input', {bubbles:true})); })()`)
      const geometry = () => page.evaluate(`['.workspace__scroll', '.composer-resident textarea'].map(selector => { const {x,y,width,height} = document.querySelector(selector).getBoundingClientRect(); return [x,y,width,height] })`)
      const before = await geometry()
      await page.evaluate(`${control}.focus({preventScroll:true})`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, visible)
      expect(await geometry()).toEqual(before)
      const header = await page.evaluate(`document.querySelector('.project-topbar').innerText`)
      expect(header).toContain("Release train")
      expect(header).toContain("Master")
      expect(header).toContain("Active")
      for (const action of ["Project home", "Refresh project", "Close project", "Activity"]) expect(await page.evaluate(`(()=>{const el=[...document.querySelectorAll('.project-topbar button,.project-topbar a')].filter(e=>e.getClientRects().length && !e.closest('[inert]')).find(e=>(e.getAttribute('aria-label')||e.textContent).trim()===${JSON.stringify(action)});return !!el && !el.disabled && !!el.querySelector('svg')})()`), action).toBe(true)
      expect(await page.evaluate(`document.activeElement.id`)).toBe("project-context-panel")
      await page.pressEscape()
      await until(page, `${control}.getAttribute('aria-expanded') === 'false' && document.activeElement === ${control}`)
      expect(await page.evaluate(visible)).toBe(false)
      expect(await geometry()).toEqual(before)
      expect(await page.evaluate(`window.projectChat.every((node, i) => node === document.querySelector(['.workspace__scroll', '.transcript', '.composer-resident textarea'][i])) && window.projectChat[2].value === 'Keep this release draft'`)).toBe(true)
      expect(await page.evaluate("location.href")).toBe(route)
      expect(await page.evaluate("window.remoteMutationReport()")).toEqual(requests)
      console.log("Stationary Project chat rectangles", JSON.stringify(before))
    } finally { await page.close() }
  }, 60_000)

  test("Project panel keeps close with its title, action icons together, and the footer clear", async () => {
    for (const [width, theme, scale] of [[1440, "dark", 1], [1024, "light", 1.5]] as const) {
      const page = await open(width, "", theme)
      try {
        await openProject(page, width)
        await page.evaluate(`document.fonts.ready.then(() => {
          const root = document.documentElement
          for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm', '--yc-size-2xl', '--yc-size-3xl']) root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
        })`)
        const layout = await page.evaluate(`(() => {
          const panel = document.querySelector('.project-desktop'), header = panel.querySelector('.project-topbar')
          const box = (selector) => panel.querySelector(selector).getBoundingClientRect()
          const title = box('h1'), close = box('[aria-label="Close project"]'), refresh = box('[aria-label="Refresh project"]')
          const projects = box('.project-heading__actions .button:first-child'), companion = box('[aria-label="Activity"]')
          const actions = Array.from(panel.querySelectorAll('.project-heading__actions .button'), button => button.getBoundingClientRect())
          const status = box('.project-status'), freshness = box('.project-freshness')
          const footer = [...document.querySelectorAll('.composer--footer .composer__controls, .status-footer--standalone')].find(node => node.getClientRects().length)
          const footerTop = footer.getBoundingClientRect().top, panelBottom = panel.getBoundingClientRect().bottom
          const footerAction = footer.querySelector('[data-key="commands"]').getBoundingClientRect()
          return {
            closeAlongsideTitle: close.top < title.bottom && close.bottom > title.top && close.left >= title.right,
            actionsAligned: Math.abs(projects.top - refresh.top) < 1 && Math.abs(companion.top - refresh.top) < 1,
            actionBoxes: actions.map(action => [action.top, action.height]),
            fullTargets: actions.length === 4 && actions.every(action => Math.abs(action.top - refresh.top) < 1 && Math.abs(action.bottom - refresh.bottom) < 1 && action.height >= 44),
            metadataSeparate: Math.min(status.top, freshness.top) >= title.bottom && Math.max(status.bottom, freshness.bottom) <= projects.top,
            coordinationLabeled: panel.querySelector('[aria-label="Expand project coordination"]').textContent.trim() === 'Project coordination',
            footerClear: panelBottom <= footerTop && footer.contains(document.elementFromPoint(footerAction.x + footerAction.width / 2, footerAction.y + footerAction.height / 2)),
            fits: header.scrollWidth <= header.clientWidth && panel.scrollWidth <= panel.clientWidth,
            clearance: Math.round(footerTop - panelBottom),
          }
        })()`)
        expect(layout, `${width}px ${theme}: ${JSON.stringify(layout)}`).toMatchObject({ closeAlongsideTitle: true, actionsAligned: true, fullTargets: true, metadataSeparate: true, coordinationLabeled: true, footerClear: true, fits: true })
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) await Bun.write(`${dir}/project-polished-${width}-${theme}.png`, Buffer.from(await page.screenshot(), "base64"))
        console.log("Project overlay header and footer", width, theme, JSON.stringify(layout))
      } finally { await page.close() }
    }
  }, 90_000)

  test("Project overview keeps member controls and remains independent", async () => {
    for (const width of [1440, 390]) {
      const page = await open(width)
      try {
        await openProject(page, width)
        const overviewID = await disclosure(page, overview, true)
        if (width === 390) await dismissProjectDialog(page)
        const identityID = width === 1440 ? await disclosure(page, identity, true) : undefined
        if (width === 390) { await click(page, "Project"); await until(page, `!!${button(overview)}`) }
        const currentOverviewID = await disclosure(page, overview, true)
        if (width === 1440) expect(currentOverviewID).toBe(overviewID)
        expect(currentOverviewID).not.toBe(identityID)
        expect(await page.evaluate(`${controlled(overview)}.querySelector('[role="meter"]').getAttribute('aria-valuetext')`)).toBe("1 of 2 running")
        const requests = await page.evaluate("window.remoteMutationReport()")
        const memberDetails = "Details for Update checkout API"
        const memberOpen = "Open session Update checkout API"
        await click(page, memberDetails)
        expect(await page.evaluate(expanded(memberDetails))).toBe("true")
        await click(page, overview)
        expect(await disclosure(page, overview, false)).toBe(currentOverviewID)
        for (const action of ["Expand project coordination", "Project sessions", "Project settings", "New session…", "Add session…", memberDetails, memberOpen]) expect(await page.evaluate(usable(action)), action).toBe(true)
        expect(await page.evaluate(`${button("Project sessions")}.innerText`)).toMatch(/Sessions\s+5\s+1 waiting/)
        expect(await page.evaluate(expanded("Project sessions"))).toBe("true")
        expect(await page.evaluate(expanded(memberDetails))).toBe("true")
        expect(await page.evaluate(`!!${button("Remove Update checkout API from project")}`)).toBe(true)
        await click(page, "Project sessions")
        expect(await page.evaluate(expanded("Project sessions"))).toBe("false")
        await click(page, "Project sessions")
        expect(await page.evaluate(expanded(overview))).toBe("false")
        expect(await page.evaluate(expanded(memberDetails))).toBe("true")

        if (width === 1440) {
          await click(page, "Project")
          expect(await page.evaluate(expanded("Project"))).toBe("false")
        } else {
          await dismissProjectDialog(page)
        }
        await click(page, "Project")
        if (width === 1440) {
          expect(await disclosure(page, identity, true)).toBe(identityID)
          await click(page, identity)
          expect(await disclosure(page, identity, false)).toBe(identityID)
        }
        await until(page, `!!${button(overview)}`)
        const reopenedID = await disclosure(page, overview, false)
        if (width === 1440) expect(reopenedID).toBe(currentOverviewID)
        expect(await page.evaluate(usable(memberOpen))).toBe(true)
        await click(page, overview)
        expect(await disclosure(page, overview, true)).toBe(reopenedID)
        expect(await page.evaluate(`${controlled(overview)}.querySelector('[role="meter"]').getAttribute('aria-valuetext')`)).toBe("1 of 2 running")
        if (width === 390) await dismissProjectDialog(page)
        if (width === 1440) expect(await disclosure(page, identity, false)).toBe(identityID)
        expect(await page.evaluate("window.remoteMutationReport()")).toEqual(requests)
        if (width === 1440) { await click(page, identity); await disclosure(page, identity, true) }
        if (width === 1440) await click(page, memberOpen)
        else { await click(page, "Project"); await until(page, `!!${button(memberOpen)}`); await click(page, memberOpen) }
        const title = width === 390 ? ".top-bar__title" : ".project-topbar h1"
        await until(page, `new URL(location.href).searchParams.get('session_id') === 'ses_api' && document.querySelector('${title}')?.textContent === 'Update checkout API'`)
        if (width === 390) expect(await page.evaluate(`!!document.querySelector('dialog.project-sheet')`)).toBe(false)
        expect(await page.evaluate("window.remoteMutationReport()")).toEqual(requests)
      } finally { await page.close() }
    }
  }, 45_000)

  test("Project context leaves chat width intact and retains the waiting count", async () => {
    const page = await open(1024)
    try {
      await openProject(page, 1024)
      const before = await page.evaluate(`document.querySelector('.workspace__main').getBoundingClientRect().width`, decodeNumber)
      const requests = await page.evaluate(`window.remoteMutationReport().length`)
      await page.evaluate(`${button("Project")}.focus({preventScroll:true})`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `${button("Project")}?.getAttribute('aria-expanded')==='false'`)
      expect(await page.evaluate(`document.activeElement===${button("Project")}`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.workspace__main').getBoundingClientRect().width`)).toBe(before)
      expect(await page.evaluate(`${button("Project")}.getAttribute("aria-description")`)).toContain("1 waiting")
      expect(await page.evaluate(`document.querySelector('.app').classList.contains('app--rail-collapsed')`)).toBe(false)
      expect(await page.evaluate(`!!document.querySelector('.project-desktop [inert]') || !document.querySelector('.project-desktop').getClientRects().length`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(requests)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-1440`)
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "Open Master conversation for Release train")
      await until(page, `!!${button("Project")}`)
      expect(await page.evaluate(`${button("Project")}.getAttribute('aria-expanded')`)).toBe("false")
      await click(page, "Project")
      await until(page, `document.querySelector('.project-desktop .project-member')?.getClientRects().length>0`)
      expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
      await page.evaluate(`${button("Project sessions")}.focus({preventScroll:true})`)
      const scroll = await page.evaluate(`window.scrollY`)
      await page.pressKey("Escape", "Escape", 27)
      await until(page, `${button("Project")}?.getAttribute('aria-expanded')==='false'`)
      expect(await page.evaluate(`document.activeElement===${button("Project")}`)).toBe(true)
      expect(await page.evaluate(`window.scrollY`)).toBe(scroll)
      expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(requests)
    } finally {
      if (await page.evaluate(`!!${button("Project")}`)) await click(page, "Project")
      await page.close()
    }
  }, 30_000)

  test("member refresh preserves the row, open details, focused action and panel scroll", async () => {
    const page = await open(1440, "coordinationTime=1700000000000")
    try {
      await openProject(page)
      if (await page.evaluate(`!!${button("Details for Update checkout API")}`)) await click(page, "Details for Update checkout API")
      await until(page, `!!${button("Remove Update checkout API from project")}`)
      await until(page, `${button("Remove Update checkout API from project")}.closest('.collapsible').getAnimations().every(animation=>animation.playState!=='running')`)
      await page.evaluate(`(() => {
        window.projectAction=${button("Remove Update checkout API from project")};
        window.projectRow=window.projectAction.closest('.project-member');
        window.projectAddedRows=0;
        window.projectObserver=new MutationObserver(records=>{
          for(const record of records) for(const node of record.addedNodes)
            if(node instanceof Element) window.projectAddedRows+=Number(node.matches('.project-member'))+node.querySelectorAll('.project-member').length;
        });
        window.projectObserver.observe(document.querySelector('.project-desktop .project-members'),{childList:true,subtree:true});
        window.projectAction.focus({preventScroll:true});
        const body=document.querySelector('.project-desktop .project-panel__body');
        body.scrollTop=40;
        window.projectScroll=body.scrollTop;
      })()`)
      const metrics = await page.evaluate(`(async () => {
        const started=performance.now();
        await window.coordinationRefresh();
        await new Promise(requestAnimationFrame);
        window.projectObserver.disconnect();
        return {addedRows:window.projectAddedRows,elapsedMs:performance.now()-started,retainedRow:window.projectRow===${button("Remove Update checkout API from project")}?.closest('.project-member'),retainedFocus:document.activeElement===window.projectAction};
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, addedRows: (decodeNumber)(record["addedRows"]), elapsedMs: (decodeNumber)(record["elapsedMs"]), retainedRow: (decodeBoolean)(record["retainedRow"]), retainedFocus: (decodeBoolean)(record["retainedFocus"]) } })
      console.log("Project background refresh", JSON.stringify(metrics))
      expect(metrics.addedRows).toBe(0)
      expect(metrics.retainedRow).toBe(true)
      expect(metrics.retainedFocus).toBe(true)
      expect(await page.evaluate(`${button("Details for Update checkout API")}.getAttribute('aria-expanded')`)).toBe("true")
      expect(await page.evaluate(`Math.abs(document.querySelector('.project-desktop .project-panel__body').scrollTop-window.projectScroll)`)).toBeLessThanOrEqual(1)
      expect(await page.evaluate(`document.querySelector('.project-desktop').textContent`)).toContain("Which column should checkout read?")
      expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(0)
    } finally { await page.close() }
  }, 30_000)

  test("Project sections collapse independently and retain a focused Settings draft through refresh", async () => {
    const page = await open(1440, "coordinationTime=1700000000000")
    try {
      await openProject(page)
      await click(page, "Project settings")
      expect(await page.evaluate(`document.querySelector('.project-settings')?.textContent`)).toContain("Effective categories:")
      await setField(page, "Project name", "Unsaved project title")
      await page.evaluate(`(() => {
        window.projectDraft=document.querySelector('.project-desktop .project-settings input');
        window.projectDraft.focus({preventScroll:true});
      })()`)
      await page.evaluate(`window.coordinationRefresh()`)
      expect(await page.evaluate(`document.activeElement===window.projectDraft`)).toBe(true)
      expect(await page.evaluate(`window.projectDraft.value`)).toBe("Unsaved project title")
      await page.evaluate(`${button("Project sessions")}.focus({preventScroll:true})`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`${button("Project sessions")}.getAttribute('aria-expanded')`)).toBe("false")
      expect(await page.evaluate(`${button("Project sessions")}.textContent`)).toContain("1 waiting")
      expect(await page.evaluate(`${button("Project settings")}.getAttribute('aria-expanded')`)).toBe("true")
      await page.evaluate(`${button("Project settings")}.focus({preventScroll:true})`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`${button("Project settings")}.getAttribute('aria-expanded')`)).toBe("false")
      expect(await page.evaluate(`!!window.projectDraft.closest('[inert]')`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`window.projectDraft===document.querySelector('.project-desktop .project-settings input')`)).toBe(true)
      expect(await page.evaluate(`window.projectDraft.value`)).toBe("Unsaved project title")
      expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(0)
      await openSheet(page)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/projects"]').click()`)
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await until(page, `${button("Open Master conversation for Docs sweep")} !== undefined`)
      await click(page, "Open Master conversation for Docs sweep")
      await until(page, `!!${button("Project")}`)
      if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Docs sweep')`)
      expect(await page.evaluate(`${button("Project settings")}.getAttribute('aria-expanded')`)).toBe("false")
      await click(page, "Project settings")
      expect(await page.evaluate(`document.querySelector('.project-desktop .project-settings input').value`)).toBe("Docs sweep")
      expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(0)
    } finally { await page.close() }
  }, 30_000)

  test("list, master chat and phone sheet render in both themes with no horizontal overflow", async () => {
    for (const width of [390, 1440]) for (const theme of ["light", "dark"]) {
      const page = await open(width, "", theme)
      try {
        await until(page, `document.querySelectorAll('.project-box').length===2`)
        expect(await page.evaluate(`document.querySelector('.projects').textContent`)).toContain("Paused · interrupted")
        expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
        await openProject(page, width)
        expect(await page.evaluate(`document.querySelector('${panel(width)} .project-member').dataset.master`)).toBe("true")
        await click(page, "Details for Update checkout API")
        expect(await page.evaluate(`document.querySelector('${panel(width)}').textContent`)).toContain("driven by Migration agent · master subagent")
        expect(await page.evaluate(`document.querySelector('${panel(width)} [role=meter]').getAttribute('aria-valuetext')`)).toBe("1 of 2 running")
        expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
      } finally { await page.close() }
    }
  }, 120_000)

  test("loading, empty, error and unsupported lists retain orientation", async () => {
    for (const [mode, text] of [["loading", "Loading projects…"], ["empty", "No projects"], ["error", "Projects are unavailable"], ["unsupported", "Update YCoding on this machine"]]) {
      const page = await open(390, `coordination=${mode}`)
      try { await until(page, `document.querySelector('.projects').textContent.includes(${JSON.stringify(text)})`); expect(await page.evaluate(`document.querySelector('.projects h1').textContent`)).toBe("Projects") } finally { await page.close() }
    }
  }, 60_000)

  test("creates a project with an existing Master and does not create another Session", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Release next")
      await openCreateDisclosure(page, "Master session")
      await click(page, "Use as master Triage flaky tests")
      await click(page, "Create project")
      await openMasterFromProjectHome(page, "Release next")
      expect((await mutations(page, "coordination.create"))[0]?.input).toEqual({ name: "Release next", masterSessionID: "ses_available", memberSessionIDs: [] })
      expect(await mutations(page, "session.create")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("creates a Master in a chosen directory then creates the project", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "New master project")
      await openCreateDisclosure(page, "Master session")
      await click(page, "Create a new Session")
      await openCreateDisclosure(page, "Workspace")
      await chooseKnownDirectory(page)
      await click(page, "Create project")
      await openMasterFromProjectHome(page, "New master project")
      expect(await mutations(page, "session.create")).toHaveLength(1)
      expect(await mutations(page, "coordination.create")).toHaveLength(1)
    } finally { await page.close() }
  }, 30_000)

  test("live counts include the Master everywhere while the concurrency meter counts members only", async () => {
    const page = await open()
    try {
      await openProjectHome(page)
      await click(page, "Execution")
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      const card = await page.evaluate(`[...document.querySelectorAll('.project-card')].find(e=>e.textContent.includes('Release train')).querySelector('.project-meta').textContent`)
      expect(card).toBe("2 running · 1 waiting · 1 failed · 5 Sessions")
      await click(page, "Open Master conversation for Release train")
      await until(page, `!!${button("Project")}`)
      if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
      await until(page, `document.querySelectorAll('${panel(1440)} .project-member').length===5`)
      await openSheet(page)
      expect(await page.evaluate(`!!document.querySelector('.overlay--sessions-sheet [aria-label="Search sessions"]') && !document.querySelector('.project-rail')`)).toBe(true)
      await closeSheet(page)
      expect(await sessionCounts(page)).toEqual({ tab: 5, rows: 5, live: { running: 2, waiting: 1, idle: 1, failed: 1 } })
      expect(await page.evaluate(`document.querySelector('${panel(1440)} [role=meter]').getAttribute('aria-valuetext')`)).toBe("1 of 2 running")
      expect(await page.evaluate(`document.querySelector('${panel(1440)} .project-meter__label').textContent`)).toContain("Member concurrency limit")
    } finally { await page.close() }
  }, 30_000)

  test("a new Master in a chosen directory carries through create project, add existing and create member with consistent counts", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Fresh project")
      await openCreateDisclosure(page, "Master session")
      await click(page, "Create a new Session")
      await openCreateDisclosure(page, "Workspace")
      await chooseKnownDirectory(page)
      await click(page, "Create project")
      await openMasterFromProjectHome(page, "Fresh project")
      const created = await mutations(page, "session.create")
      expect(created).toHaveLength(1)
      expect(created[0]?.input).toEqual({ id: expect.stringMatching(/^ses_/), workspace: "workspace_fixture", title: "Fresh project" })
      expect((await mutations(page, "coordination.create"))[0]?.input).toEqual({ name: "Fresh project", masterSessionID: created[0]?.input.id, memberSessionIDs: [] })
      await until(page, `document.querySelectorAll('${panel(1440)} .project-member').length===1`)
      expect(await sessionCounts(page)).toEqual({ tab: 1, rows: 1, live: { running: 0, waiting: 0, idle: 1, failed: 0 } })
      expect(await page.evaluate(`document.querySelector('${panel(1440)} .project-meter__label').textContent`)).toContain("Members running")

      await click(page, "Add session…")
      await click(page, "Add Triage flaky tests")
      await until(page, `!document.querySelector('dialog[open]') && document.querySelectorAll('${panel(1440)} .project-member').length===2`)
      expect(await sessionCounts(page)).toEqual({ tab: 2, rows: 2, live: { running: 0, waiting: 0, idle: 2, failed: 0 } })

      await click(page, "New session…")
      await chooseKnownDirectory(page)
      await click(page, "Create and add")
      await until(page, `!document.querySelector('dialog[open]') && document.querySelectorAll('${panel(1440)} .project-member').length===3`)
      expect(await sessionCounts(page)).toEqual({ tab: 3, rows: 3, live: { running: 0, waiting: 0, idle: 3, failed: 0 } })
      expect(await page.evaluate(`document.querySelector('${panel(1440)} [role=meter]')?.getAttribute('aria-valuetext') ?? document.querySelector('${panel(1440)} .project-meter strong').textContent`)).toBe("0 · no limit")

      const members = await mutations(page, "coordination.attach")
      expect(members.map((entry) => entry.input.sessionID)).toEqual(["ses_available", expect.stringMatching(/^ses_/)])
      expect(members.every((entry) => !("memberSessionIDs" in entry.input) && !("revision" in entry.input))).toBe(true)
      expect(await mutations(page, "coordination.update")).toHaveLength(0)
      const sessionCreates = await mutations(page, "session.create")
      expect(sessionCreates).toHaveLength(2)
      expect(sessionCreates[1]?.input).not.toHaveProperty("title")

      await until(page, `!!${button("Project home")}`)
      await click(page, "Project home")
      await click(page, "Execution")
      await until(page, `[...document.querySelectorAll('.project-card')].some(e=>e.textContent.includes('Fresh project'))`)
      expect(await page.evaluate(`[...document.querySelectorAll('.project-card')].find(e=>e.textContent.includes('Fresh project')).querySelector('.project-meta').textContent`)).toBe("0 running · 3 Sessions")
    } finally { await page.close() }
  }, 60_000)

  test("a new Master is titled with the Project name unless a title is typed, and the created Session shows it", async () => {
    for (const typed of ["", "  Release lead  "]) {
      const page = await open()
      try {
        await until(page, `document.querySelectorAll('.project-box').length===2`)
        await click(page, "New project")
        await setField(page, "Project name", "Billing migration")
        await openCreateDisclosure(page, "Master session")
        await click(page, "Create a new Session")
        expect(await page.evaluate(`[...document.querySelectorAll('label')].find(e=>e.textContent.includes('Session title')).querySelector('input').placeholder`)).toBe("Defaults to the Project name")
        if (typed) await setField(page, "Session title", typed)
        await openCreateDisclosure(page, "Workspace")
        await chooseKnownDirectory(page)
        await click(page, "Create project")
        const expected = typed.trim() || "Billing migration"
        await openMasterFromProjectHome(page, "Billing migration")
        expect((await mutations(page, "session.create"))[0]?.input).toMatchObject({ workspace: "workspace_fixture", title: expected })
        await until(page, `document.querySelector('${panel(1440)} .project-member strong')?.textContent===${JSON.stringify(expected)}`)
      } finally { await page.close() }
    }
  }, 60_000)

  test("a new member takes the typed title, and stays untitled when none is typed", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "New session…")
      await setField(page, "Session title", "Docs member")
      await chooseKnownDirectory(page)
      await click(page, "Create and add")
      await until(page, `!document.querySelector('dialog[open]') && document.querySelectorAll('${panel(1440)} .project-member').length===6`)
      expect((await mutations(page, "session.create"))[0]?.input).toMatchObject({ title: "Docs member" })
      expect(await page.evaluate(`[...document.querySelectorAll('${panel(1440)} .project-member strong')].at(-1).textContent`)).toBe("Docs member")
      await click(page, "New session…")
      await chooseKnownDirectory(page)
      await click(page, "Create and add")
      await until(page, `!document.querySelector('dialog[open]') && document.querySelectorAll('${panel(1440)} .project-member').length===7`)
      expect((await mutations(page, "session.create"))[1]?.input).not.toHaveProperty("title")
      expect(await page.evaluate(`[...document.querySelectorAll('${panel(1440)} .project-member strong')].at(-1).textContent`)).toBe("New session")
    } finally { await page.close() }
  }, 60_000)

  test("adds, removes and deletes member Sessions through their distinct operations", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "Add session…")
      expect(await page.evaluate(`document.querySelector('dialog[open]').textContent`)).toContain("Attach a running root Session from any directory without restarting it.")
      await click(page, "Add Triage flaky tests")
      await until(page, `!document.querySelector('dialog[open]')`)
      expect((await mutations(page, "coordination.attach"))[0]?.input).toEqual({ groupID: "cgrp_release", sessionID: "ses_available" })
      await click(page, "Details for Triage flaky tests")
      await click(page, "Remove Triage flaky tests from project")
      await until(page, `window.remoteMutationReport().filter(x=>x.operation==='coordination.detach').length===1`)
      await until(page, `document.body.innerText.includes('Triage flaky tests removed. The Session keeps its history. Removal does not wake it.')`)
      expect((await mutations(page, "coordination.detach"))[0]?.input).toEqual({ groupID: "cgrp_release", sessionID: "ses_available" })
      expect(await mutations(page, "coordination.update")).toHaveLength(0)
      await click(page, "Details for Audit dashboards")
      await click(page, "Delete session Audit dashboards")
      expect(await mutations(page, "session.remove")).toHaveLength(0)
      await click(page, "Delete Session")
      await until(page, `!document.querySelector('dialog[open]')`)
      expect((await mutations(page, "session.remove"))[0]?.input).toEqual({ sessionID: "ses_audit" })
    } finally { await page.close() }
  }, 30_000)

  test("creates and attaches a member once at the typed non-Git directory", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "New session…")
      await page.evaluate(`(()=>{const field=document.getElementById('project-directory-path');field.value='/external/review-notes';field.dispatchEvent(new InputEvent('input',{bubbles:true}))})()`)
      await click(page, "Create and add")
      await until(page, `!document.querySelector('dialog[open]')`)
      const opened = await mutations(page, "workspace.open")
      expect(opened.map((request) => request.input)).toEqual([{ directory: "/external/review-notes", create: true }])
      const created = await mutations(page, "session.create")
      expect(created.map((request) => request.input)).toEqual([{ id: expect.stringMatching(/^ses_/), workspace: expect.stringMatching(/^workspace_opened_/) }])
      expect((await mutations(page, "coordination.attach")).map((request) => request.input)).toEqual([{ groupID: "cgrp_release", sessionID: created[0]?.input.id }])
      expect(await mutations(page, "coordination.update")).toHaveLength(0)
      await click(page, "Details for New session")
      expect(await page.evaluate(`document.querySelector('${panel(1440)} .project-member:last-child .project-member__details').textContent`)).toContain("/external/review-notes")
    } finally { await page.close() }
  }, 30_000)

  test("a typed Windows, home or UNC member directory reaches the remote payload exactly, with only outer whitespace trimmed", async () => {
    for (const typed of ["  C:\\Work\\Repo  ", "D:/Work/Repo", "\\\\fileserver\\share\\Team\\Plan", "~\\notes", "  /srv/new app  "]) {
      const page = await open()
      try {
        await openProject(page)
        await click(page, "New session…")
        await typeDirectory(page, typed)
        await click(page, "Create and add")
        await until(page, `!document.querySelector('dialog[open]')`)
        const opened = await mutations(page, "workspace.open")
        expect(opened.map((request) => request.input)).toEqual([{ directory: typed.trim(), create: true }])
        const created = await mutations(page, "session.create")
        expect(created.map((request) => request.input)).toEqual([{ id: expect.stringMatching(/^ses_/), workspace: expect.stringMatching(/^workspace_opened_/) }])
        expect((await mutations(page, "coordination.attach")).map((request) => request.input)).toEqual([{ groupID: "cgrp_release", sessionID: created[0]?.input.id }])
        expect(await mutations(page, "coordination.update")).toHaveLength(0)
      } finally { await page.close() }
    }
  }, 120_000)

  test("a new Project Master at a typed Windows directory is created exactly as typed", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-box').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Windows project")
      await openCreateDisclosure(page, "Master session")
      await click(page, "Create a new Session")
      await openCreateDisclosure(page, "Workspace")
      await typeDirectory(page, "  C:\\Work\\Repo  ")
      await click(page, "Create project")
      await openMasterFromProjectHome(page, "Windows project")
      const opened = await mutations(page, "workspace.open")
      expect(opened.map((request) => request.input)).toEqual([{ directory: "C:\\Work\\Repo", create: true }])
      const created = await mutations(page, "session.create")
      expect(created.map((request) => request.input)).toEqual([{ id: expect.stringMatching(/^ses_/), workspace: expect.stringMatching(/^workspace_opened_/), title: "Windows project" }])
      expect((await mutations(page, "coordination.create"))[0]?.input).toEqual({ name: "Windows project", masterSessionID: created[0]?.input.id, memberSessionIDs: [] })
    } finally { await page.close() }
  }, 30_000)

  test("a drive-relative, bare relative or incomplete UNC directory is refused with no remote write", async () => {
    for (const typed of ["C:work", "C:", "work\\repo", "relative/path", "\\\\fileserver", "\\\\fileserver\\", "\\\\?\\C:\\x"]) {
      const page = await open()
      try {
        await openProject(page)
        await click(page, "New session…")
        await typeDirectory(page, typed)
        await click(page, "Create and add")
        await until(page, `[...document.querySelectorAll('dialog[open] [role=alert]')].some(alert=>alert.textContent.includes('Enter an absolute path'))`)
        expect(await mutations(page, "workspace.open")).toHaveLength(0)
        expect(await mutations(page, "session.create")).toHaveLength(0)
        expect(await mutations(page, "coordination.attach")).toHaveLength(0)
        expect(await mutations(page, "coordination.update")).toHaveLength(0)
      } finally { await page.close() }
    }
  }, 120_000)

  test("opens a member and returns to the master, including inline event links", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "Open session Docs worker")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Member of Release train')`)
      expect(await page.evaluate(`document.querySelector('.project-context').textContent`)).toContain("master Release lead")
      await click(page, "Back to project chat")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release train')`)
      await until(page, `document.querySelectorAll('.project-event').length===2`)
      await page.evaluate(`document.querySelector('.project-event a').click()`)
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Member of Release train')`)
    } finally { await page.close() }
  }, 30_000)

  test("saves name, concurrency, delegation, notifications and retains the former Master as a member", async () => {
    const page = await open()
    try {
      await openProject(page)
      await click(page, "Project settings")
      await setField(page, "Project name", "Release renamed")
      await click(page, "Save name")
      await until(page, `document.querySelector('.project-heading h1')?.textContent==='Release renamed'`)
      await setField(page, "Members running at once", "3")
      await click(page, "Save concurrency")
      await until(page, `window.remoteMutationReport().filter(x=>x.operation==='coordination.update').length===2`)
      expect((await mutations(page, "coordination.update"))[1]?.input.settings).toEqual({ concurrency: 3 })
      await click(page, "Narrow for this project")
      await click(page, "Save delegation")
      await until(page, `window.remoteMutationReport().filter(x=>x.operation==='coordination.update').length===3`)
      await click(page, "All masters")
      expect(await page.evaluate(`Object.values(JSON.parse(localStorage.getItem('ycoding.remote.notification-filter.projects'))).map(filter => filter.scope).join()`)).toBe("coordinators")
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.notification-filter')`)).toBe(null)
      await click(page, "Change master…")
      await click(page, "Use as master Docs worker")
      await until(page, `!document.querySelector('dialog[open]')`)
      const changed = (await mutations(page, "coordination.update")).at(-1)!.input
      expect(changed.masterSessionID).toBe("ses_docs")
      expect(changed.memberSessionIDs).toContain("ses_lead")
    } finally { await page.close() }
  }, 30_000)

  test("deleting a project confirms and preserves every Session", async () => {
    const page = await open()
    try {
      await openProjectHome(page)
      await click(page, "Execution")
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "Settings")
      await click(page, "Delete project Release train")
      expect(await page.evaluate(`document.querySelector('dialog').textContent`)).toContain("keep running and keep their histories")
      await click(page, "Delete project")
      await until(page, `document.querySelectorAll('.project-box').length===1`)
      expect((await mutations(page, "coordination.delete"))[0]?.input).toEqual({ groupID: "cgrp_release" })
      expect(await mutations(page, "session.remove")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("phone sheet traps keyboard focus, Escape closes it, and focus returns to its trigger", async () => {
    const page = await open(390)
    try {
      await openProject(page, 390)
      await page.evaluate(`document.querySelector('dialog .overlay__close').focus()`)
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await page.evaluate(`!!document.activeElement.closest('dialog')`)).toBe(true)
      await page.evaluate(`${button("Project home")}.focus()`)
      await dismissProjectDialog(page, "Release train", false)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `!!document.querySelector('dialog[open].project-sheet')`)
      await page.evaluate(`${button("Project home")}.focus()`)
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      await until(page, `document.activeElement === ${button("Close Release train")} && !!document.querySelector('dialog[open] [role="tooltip"]')`)
      await dismissProjectDialog(page, "Release train", true)
    } finally { await page.close() }
  }, 30_000)

  test("project sheet returns focus to the visible opener across responsive changes", async () => {
    const page = await open(1023)
    try {
      await openProject(page, 1023)
      await dismissProjectDialog(page)
      await click(page, "Project")
      await until(page, `!!document.querySelector('dialog[open].project-sheet')`)
      await page.setViewport(390, 900)
      await dismissProjectDialog(page)
      await click(page, "Project")
      await until(page, `!!document.querySelector('dialog[open].project-sheet')`)
      await page.setViewport(1440, 900)
      await dismissProjectDialog(page)
    } finally { await page.close() }
  }, 30_000)

  test("Project layout reflows at the panel breakpoint and the minimum phone width", async () => {
    for (const width of [320, 1023, 1024]) {
      const page = await open(width)
      try {
        await openProject(page, width)
        expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
        if (width < 1024) expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(1)
        else expect(await page.evaluate(`document.querySelector('.project-desktop').getClientRects().length>0`)).toBe(true)
      } finally { await page.close() }
    }
  }, 60_000)

  test("an unconfirmed Session creation cannot accidentally create a duplicate", async () => {
    const page = await open(1440, "creation=unknown")
    try {
      await openProject(page)
      await click(page, "New session…")
      await chooseKnownDirectory(page)
      await click(page, "Create and add")
      await until(page, `document.querySelector('dialog').textContent.includes('may already exist')`)
      expect(await page.evaluate(`${button("Create and add")}.disabled`)).toBe(true)
      expect(await mutations(page, "session.create")).toHaveLength(1)
      expect(await mutations(page, "coordination.attach")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("a phone action replaces the sheet with one dialog and returns focus to Project", async () => {
    const page = await open(390)
    try {
      await openProject(page, 390)
      await click(page, "New session…")
      await until(page, `document.querySelector('dialog[open]')?.getAttribute('aria-label')==='New session in this project'`)
      await until(page, `!document.querySelector('dialog.project-sheet')`)
      expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(1)
      await dismissProjectDialog(page, "New session in this project")
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 30_000)

  test("Screen 82 create action navigates to the created Project Home even when the follow-up overview reread is stale", async () => {
    const page = await open(1440, "coordinationCreate=stale")
    try {
      await until(page, `!!${button("New project")} && !${button("New project")}.disabled`)
      await click(page, "New project")
      await setField(page, "Project name", "Launch parity")
      await setField(page, "Outcome", "Deliver verified Project Home")
      await openCreateDisclosure(page, "Master session")
      await until(page, `!!${button("Use as master Triage flaky tests")}`)
      await click(page, "Use as master Triage flaky tests")
      await click(page, "Create project")
      await until(page, `new URL(location.href).searchParams.get('group_id') === 'cgrp_new_1' || new URL(location.href).pathname === '/remote/session'`)
      expect(await page.evaluate(`new URL(location.href).pathname`)).toBe("/remote/projects")
      expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`)).toBe("cgrp_new_1")
      expect(await page.evaluate(`new URL(location.href).searchParams.get('session_id')`)).toBeNull()
      await until(page, `document.querySelector('.projects h1')?.textContent === 'Project Home' && document.querySelector('.project-home')?.textContent.includes('Deliver verified Project Home')`)
      expect((await mutations(page, "coordination.create"))[0]?.input).toEqual({
        name: "Launch parity",
        masterSessionID: "ses_available",
        memberSessionIDs: [],
        outcome: "Deliver verified Project Home",
      })
      expect(await mutations(page, "session.create")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("Screen 82 create action does not navigate when the create reply publication is invalid or mismatched", async () => {
    for (const mode of ["invalid", "mismatched"] as const) {
      const page = await open(1440, `coordinationCreate=${mode}`)
      try {
        await until(page, `!!${button("New project")} && !${button("New project")}.disabled`)
        await click(page, "New project")
        await setField(page, "Project name", "Invalid publication check")
        await openCreateDisclosure(page, "Master session")
        await until(page, `!!${button("Use as master Triage flaky tests")}`)
        await click(page, "Use as master Triage flaky tests")
        await click(page, "Create project")
        await until(page, `!!document.querySelector('form.project-create [role="alert"]') || new URL(location.href).pathname !== '/remote/projects' || !document.querySelector('form.project-create')`)
        expect(await page.evaluate(`new URL(location.href).pathname`)).toBe("/remote/projects")
        expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`)).toBeNull()
        expect(await page.evaluate(`new URL(location.href).searchParams.get('session_id')`)).toBeNull()
        expect(await page.evaluate(`!!document.querySelector('form.project-create')`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('form.project-create [role="alert"]')?.textContent ?? ''`)).toContain("unreadable or mismatched Project")
        expect(await mutations(page, "coordination.create")).toHaveLength(1)
      } finally { await page.close() }
    }
  }, 60_000)
})
