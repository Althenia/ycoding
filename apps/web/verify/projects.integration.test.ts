import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeDictionary, decodeNumber, decodeRecord } from "./cdp"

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
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function until(page: Page, expression: string, timeout = 8_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) { if (await page.evaluate(expression)) return; await Bun.sleep(40) }
  throw new Error(`Projects did not settle: ${expression}`)
}
async function open(width = 1440, extra = "", theme = "light") {
  const page = await browser!.openPage()
  await page.setViewport(width, 900)
  if (width < 768) await page.setCoarsePointer(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-${width < 768 ? 390 : 1440}&${extra}`)
  await until(page, `!!document.querySelector('.projects')`, 42_000)
  await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
  return page
}
const button = (name: string) => `[...document.querySelectorAll('button,a')].filter(e=>e.getClientRects().length && !e.closest('[inert]')).find(e=>(e.getAttribute('aria-label')||e.textContent).trim()===${JSON.stringify(name)})`
const click = (page: Page, name: string) => page.evaluate(`${button(name)}.click()`)
const setField = (page: Page, label: string, value: string) => page.evaluate(`(()=>{const el=[...document.querySelectorAll('label')].find(e=>e.textContent.includes(${JSON.stringify(label)})).querySelector('input,textarea');el.value=${JSON.stringify(value)};el.dispatchEvent(new InputEvent('input',{bubbles:true}))})()`)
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
async function openProject(page: Page, width = 1440) {
  await until(page, `document.querySelectorAll('.project-card').length===2`)
  await click(page, "Open project Release train")
  await until(page, `!!${button("Project")}`)
  await click(page, "Project")
  await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release train')`)
  await until(page, `document.querySelectorAll('${panel(width)} .project-member').length===5`)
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
      await until(page, `document.querySelector('.overlay--sessions-sheet .session-list__group')?.textContent.includes('Release train (cgrp_release)') && document.querySelector('.overlay--sessions-sheet [data-session-id="ses_lead"][aria-pressed="true"]')`)
      await closeSheet(page)
      await page.evaluate(`document.querySelector('.project-heading__refresh').click()`)
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release train')`)
      await openSheet(page)
      expect(await page.evaluate(`!!document.querySelector('.overlay--sessions-sheet [data-session-id="ses_lead"][aria-pressed="true"]') && [...document.querySelectorAll('.overlay--sessions-sheet .session-list__group')].some(group => group.textContent.includes('Release train (cgrp_release)'))`, decodeBoolean)).toBe(true)
    } finally { await page.close() }
  })

  test("Project starts closed and toggles identity and roster without moving the chat", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "Open project Release train")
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
      for (const action of ["Projects", "Refresh project", "Close project", "Session companion"]) expect(await page.evaluate(`${usable(action)} && !!${button(action)}.querySelector('svg')`), action).toBe(true)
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
          const projects = box('[aria-label="Projects"]'), companion = box('[aria-label="Session companion"]')
          const status = box('.project-status'), freshness = box('.project-freshness')
          const footer = [...document.querySelectorAll('.composer--footer .composer__controls, .status-footer--standalone')].find(node => node.getClientRects().length)
          const footerTop = footer.getBoundingClientRect().top, panelBottom = panel.getBoundingClientRect().bottom
          const footerAction = footer.querySelector('[data-key="commands"]').getBoundingClientRect()
          return {
            closeAlongsideTitle: close.top < title.bottom && close.bottom > title.top && close.left >= title.right,
            actionsAligned: Math.abs(projects.top - refresh.top) < 1 && Math.abs(companion.top - refresh.top) < 1,
            metadataSeparate: Math.min(status.top, freshness.top) >= title.bottom && Math.max(status.bottom, freshness.bottom) <= projects.top,
            coordinationLabeled: panel.querySelector('[aria-label="Expand project coordination"]').textContent.trim() === 'Project coordination',
            footerClear: panelBottom <= footerTop && footer.contains(document.elementFromPoint(footerAction.x + footerAction.width / 2, footerAction.y + footerAction.height / 2)),
            fits: header.scrollWidth <= header.clientWidth && panel.scrollWidth <= panel.clientWidth,
            clearance: Math.round(footerTop - panelBottom),
          }
        })()`)
        expect(layout, `${width}px ${theme}: ${JSON.stringify(layout)}`).toMatchObject({ closeAlongsideTitle: true, actionsAligned: true, metadataSeparate: true, coordinationLabeled: true, footerClear: true, fits: true })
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
        if (width === 390) { await page.pressEscape(); await until(page, `!document.querySelector('dialog.project-sheet')`) }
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
          await page.pressEscape()
          await until(page, `!document.querySelector('dialog.project-sheet')`)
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
        if (width === 390) { await page.pressEscape(); await until(page, `!document.querySelector('dialog.project-sheet')`) }
        if (width === 1440) expect(await disclosure(page, identity, false)).toBe(identityID)
        expect(await page.evaluate("window.remoteMutationReport()")).toEqual(requests)
        if (width === 1440) { await click(page, identity); await disclosure(page, identity, true) }
        if (width === 1440) await click(page, memberOpen)
        else { await click(page, "Project"); await until(page, `!!${button(memberOpen)}`); await click(page, memberOpen) }
        await until(page, `new URL(location.href).searchParams.get('session_id') === 'ses_api' && document.querySelector('.project-topbar h1')?.textContent === 'Update checkout API'`)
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
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "Open project Release train")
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
      await until(page, `${button("Docs sweep")} !== undefined`)
      await click(page, "Docs sweep")
      await until(page, `${button("Open project Docs sweep")} !== undefined`)
      await click(page, "Open project Docs sweep")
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
        await until(page, `document.querySelectorAll('.project-card').length===2`)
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
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Release next")
      await click(page, "Use as master Triage flaky tests")
      await click(page, "Create project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Release next')`)
      expect((await mutations(page, "coordination.create"))[0]?.input).toEqual({ name: "Release next", masterSessionID: "ses_available", memberSessionIDs: [] })
      expect(await mutations(page, "session.create")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("creates a Master in a chosen directory then creates the project", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "New master project")
      await click(page, "Create a new Session")
      await chooseKnownDirectory(page)
      await click(page, "Create project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('New master project')`)
      expect(await mutations(page, "session.create")).toHaveLength(1)
      expect(await mutations(page, "coordination.create")).toHaveLength(1)
    } finally { await page.close() }
  }, 30_000)

  test("live counts include the Master everywhere while the concurrency meter counts members only", async () => {
    const page = await open()
    try {
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      const card = await page.evaluate(`[...document.querySelectorAll('.project-card')].find(e=>e.textContent.includes('Release train')).querySelector('.project-meta').textContent`)
      expect(card).toBe("2 running · 1 waiting · 1 failed · 5 Sessions")
      await openProject(page)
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
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Fresh project")
      await click(page, "Create a new Session")
      await chooseKnownDirectory(page)
      await click(page, "Create project")
      await until(page, `!!${button("Project")}`)
      if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Fresh project')`)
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

      await page.evaluate(`document.querySelector('.project-heading .text-link').click()`)
      await until(page, `[...document.querySelectorAll('.project-card')].some(e=>e.textContent.includes('Fresh project'))`)
      expect(await page.evaluate(`[...document.querySelectorAll('.project-card')].find(e=>e.textContent.includes('Fresh project')).querySelector('.project-meta').textContent`)).toBe("0 running · 3 Sessions")
    } finally { await page.close() }
  }, 60_000)

  test("a new Master is titled with the Project name unless a title is typed, and the created Session shows it", async () => {
    for (const typed of ["", "  Release lead  "]) {
      const page = await open()
      try {
        await until(page, `document.querySelectorAll('.project-card').length===2`)
        await click(page, "New project")
        await setField(page, "Project name", "Billing migration")
        await click(page, "Create a new Session")
        expect(await page.evaluate(`[...document.querySelectorAll('label')].find(e=>e.textContent.includes('Session title')).querySelector('input').placeholder`)).toBe("Defaults to the Project name")
        if (typed) await setField(page, "Session title", typed)
        await chooseKnownDirectory(page)
        await click(page, "Create project")
        const expected = typed.trim() || "Billing migration"
        await until(page, `!!${button("Project")}`)
      if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Billing migration')`)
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
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "New project")
      await setField(page, "Project name", "Windows project")
      await click(page, "Create a new Session")
      await typeDirectory(page, "  C:\\Work\\Repo  ")
      await click(page, "Create project")
      await until(page, `!!${button("Project")}`)
      if (await page.evaluate(expanded("Project")) === "false") await click(page, "Project")
      await until(page, `document.querySelector('.project-context')?.textContent.includes('Master of Windows project')`)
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
      expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.remote.notification-filter')).scope`)).toBe("coordinators")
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
      await until(page, `document.querySelectorAll('.project-card').length===2`)
      await click(page, "Delete project Release train")
      expect(await page.evaluate(`document.querySelector('dialog').textContent`)).toContain("keep running and keep their histories")
      await click(page, "Delete project")
      await until(page, `document.querySelectorAll('.project-card').length===1`)
      expect((await mutations(page, "coordination.delete"))[0]?.input).toEqual({ groupID: "cgrp_release" })
      expect(await mutations(page, "session.remove")).toHaveLength(0)
    } finally { await page.close() }
  }, 30_000)

  test("phone sheet traps keyboard focus, Escape closes it, and focus returns to its trigger", async () => {
    const page = await open(390)
    try {
      await openProject(page, 390)
      await page.evaluate(`document.querySelector('dialog .overlay__close').focus()`)
      await page.evaluate(`document.querySelector('dialog').dispatchEvent(new KeyboardEvent('keydown', {key:'Tab',shiftKey:true,bubbles:true,cancelable:true}))`)
      expect(await page.evaluate(`!!document.activeElement.closest('dialog')`)).toBe(true)
      await page.pressKey("Escape", "Escape", 27)
      await until(page, `!document.querySelector('dialog[open]')`)
      expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Project")
    } finally { await page.close() }
  }, 30_000)

  test("project sheet returns focus to the visible opener across responsive changes", async () => {
    const page = await open(1023)
    try {
      await openProject(page, 1023)
      await page.pressEscape()
      await until(page, `!document.querySelector('dialog[open]')`)
      expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Project")
      await click(page, "Project")
      await until(page, `!!document.querySelector('dialog[open].project-sheet')`)
      await page.setViewport(390, 900)
      await page.pressEscape()
      await until(page, `!document.querySelector('dialog[open]')`)
      expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Project")
      await click(page, "Project")
      await until(page, `!!document.querySelector('dialog[open].project-sheet')`)
      await page.setViewport(1440, 900)
      await page.pressEscape()
      await until(page, `!document.querySelector('dialog[open]')`)
      expect(await page.evaluate(`document.activeElement.classList.contains('project-context-toggle')`)).toBe(true)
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

  test("a phone action replaces the sheet with one dialog and returns focus to Sessions", async () => {
    const page = await open(390)
    try {
      await openProject(page, 390)
      await click(page, "New session…")
      await until(page, `document.querySelector('dialog[open]')?.getAttribute('aria-label')==='New session in this project'`)
      await Bun.sleep(300)
      expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(1)
      await page.pressKey("Escape", "Escape", 27)
      await until(page, `!document.querySelector('dialog[open]')`)
      expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Project")
    } finally { await page.close() }
  }, 30_000)
})
